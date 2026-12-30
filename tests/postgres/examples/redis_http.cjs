const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const http = require("node:http");
const net = require("node:net");
const { spawn, execFileSync } = require("node:child_process");
const { once } = require("node:events");
const { setTimeout: delay } = require("node:timers/promises");
const pass = fs.readFileSync(0, "utf8");
const id = process.env.DRILL_REDIS_ID;
const binary = path.resolve("target/release/ferrumcore-server" + (process.platform === "win32" ? ".exe" : ""));
const agent = new http.Agent({ keepAlive:true, maxSockets:1 });
const servers = [];
function request(port, route, ip, body, cookie) {
  const headers = {Host:"localhost","X-Forwarded-Proto":"https","X-Forwarded-For":ip,
    "X-CSRF-Protection":"1",Origin:"https://localhost"};
  if (cookie) headers.Cookie=cookie;
  if (body) Object.assign(headers,{"Content-Type":"application/json","Content-Length":Buffer.byteLength(body)});
  return new Promise((resolve,reject)=>{
    const req=http.request({host:"127.0.0.1",port,path:route,agent,headers,method:body?"POST":"GET",
      signal:AbortSignal.timeout(6000)},res=>{
      let data="";
      res.setEncoding("utf8");
      res.on("data",chunk=>{data+=chunk;if(data.length>32768) req.destroy(new Error("回應過長"));});
      res.on("error",reject);
      res.on("end",()=>resolve({status:res.statusCode,headers:res.headers,data}));
    });
    req.on("error",reject);
    req.end(body);
  });
}
function check(result,status) {
  assert.equal(result.status,status);
  assert.equal(result.headers["cache-control"],"no-store");
  assert.ok(!result.data.includes(pass));
  if (status>=400) {
    assert.equal(result.headers["set-cookie"],undefined);
    assert.match(result.headers["content-type"],/^application\/problem\+json/);
    const info=JSON.parse(result.data);
    assert.ok(info.trace_id && info.code && info.status===status);
  }
  if (status===429) assert.equal(result.headers["retry-after"],"1");
}
async function ready(port,expected) {
  const deadline=performance.now()+12000;
  let previous=null;
  do {
    const result=await request(port,"/health/ready","192.0.2.1").catch(error=>{
      if(error.code!=="ECONNREFUSED") throw error;
    });
    if(result?.status===expected) return;
    if (result?.status!==previous) console.log("readiness",previous=result?.status,"expected",expected);
    if(servers.some(server=>server.exitCode!==null)) throw new Error("服務已結束");
    await delay(50);
  } while (performance.now()<deadline);
  throw new Error("就緒探針未達 "+expected);
}
async function launch(name,enabled) {
  const listener=net.createServer().listen(0,"127.0.0.1");
  await once(listener,"listening");
  const port=listener.address().port;
  listener.close();
  await once(listener,"close");
  const cwd=path.join(process.env.DRILL_WORK,name);
  fs.mkdirSync(path.join(cwd,"config"),{recursive:true});
  fs.writeFileSync(path.join(cwd,"config/default.toml"),`version=1
[http]
cookies_enabled=true
trusted_proxies=['127.0.0.1/32']
[modules.auth]
enabled=true
concurrency=2
blocked_sha256=['${"1".repeat(64)}']
[modules.redis]
enabled=${enabled}
source_limit=${enabled}
login_limit=${enabled}
`);
  const env={SystemRoot:process.env.SystemRoot,FERRUM_POSTGRES:"required",FERRUM_DB_INSTANCES:"3",PGHOST:"127.0.0.1"};
  for(const key of ["DB_PORT","DB_NAME","DB_SERVICE_PASSWORD_FILE","DB_CA_FILE",
    ...(enabled?["REDIS_HOST","REDIS_PORT","REDIS_USER","REDIS_CA_FILE","REDIS_PASSWORD_FILE","REDIS_RUN_ID","REDIS_EPOCH"]:[])])
    env["FERRUM_"+key]=process.env["FERRUM_"+key];
  console.log("launch",name);
  const child=spawn(binary,["--port",String(port)],{cwd,env,stdio:['ignore','ignore','pipe']});
  child.stderr.on("data",chunk=>{
    for(const code of ["server.ready","server.dependency","server.argument","server.invalid_route","database.failed","redis.failed","config.invalid","postgres.unavailable","server.state","server.io","panicked"]) if(chunk.includes(code)) console.log(name,code,performance.now());
  });
  child.on("exit",(code,signal)=>console.log(name,"exit",code,signal));
  processes.set(port,child);
  servers.push(child);
  await ready(port,200);
  return port;
}
const processes=new Map();
const login="/api/auth/login", me="/api/auth/me";
async function measure(local,remote,cookie) {
  const usage=[local,remote].map(port=>require("./usage.cjs").capture(processes.get(port),binary,["redis","metrics","auth"]));
  let window;
  const samples=[[],[]];
  for(let i=0;i<210;i++) {
    if(i===10)window=process.hrtime.bigint();
    for(const index of i%2?[1,0]:[0,1]) {
      const port=index?remote:local;
      // Reuse a bounded client pool so the latency sample stays within the /24 creation budget.
      const ip="198.51.100."+(i%12+1);
      const start=process.hrtime.bigint();
      const result=await request(port,me,ip,null,cookie);
      const elapsed=Number(process.hrtime.bigint()-start);
      check(result,200);
      if(i>=10) samples[index].push(elapsed);
    }
  }
  const elapsed=Number(process.hrtime.bigint()-window);
  for(const [index,measurements] of samples.entries()){
    const resources=usage[index](index?"redis-session":"local-session",measurements,elapsed);
    const values=measurements.map(t=>t/1e6).sort((a,b)=>a-b);
    const p=rank=>values[Math.ceil(values.length*rank/100)-1].toFixed(3);
    console.log("SESSION redis="+index+" n="+values.length+" ms p50="+p(50)+" p95="+p(95)+" p99="+p(99),resources);
  }
}
async function main(){
  assert.match(id,/^[0-9a-f]{64}$/);
  assert.ok(pass.length>=32);
  const a=await launch("first",true), b=await launch("second",true), local=await launch("control",false);
  const signed=await request(a,login,"192.0.2.10",JSON.stringify({username:"drill.user",password:pass}));
  check(signed,200);
  const cookie=signed.headers["set-cookie"][0].split(";")[0];
  assert.ok(cookie.startsWith("__Host-session="));
  check(await request(b,me,"192.0.2.10",null,cookie),200);
  const start=performance.now();
  for (let i=0;i<6;i++) check(await request(i%2?a:b,login,"192.0.2.11","{}"),i===5?429:422);
  assert.ok(performance.now()-start<1000);
  const ipv6Start=performance.now();
  for (let i=0;i<6;i++) {
    const ip="2001:db8:42:7::"+(i+1);
    check(await request(i%2?a:b,login,ip,"{}"),i===5?429:422);
  }
  assert.ok(performance.now()-ipv6Start<1000);
  check(await request(a,login,"2001:db8:42:8::1","{}"),422);
  console.log("PASS shared IPv6 /64 login quota and separate adjacent prefix");
  let limited=0;
  for (let i=0;i<60;i++){
    const result=await request(i%2?a:b,me,"192.0.2.12");
    if(result.status===429) limited++;
    check(result,result.status===429?429:401);
  }
  assert.ok(limited>0);
  console.log("PASS shared session login=5 source_429="+limited);
  await measure(local,b,cookie);
  const control=action=>execFileSync("docker",[action,id],{timeout:15000,stdio:"ignore"});
  control("pause");
  try {
    check(await request(a,me,"192.0.2.13",null,cookie),503);
    await Promise.all([ready(a,503),ready(b,503)]);
    check(await request(b,login,"192.0.2.14","{}"),503);
    check(await request(local,me,"192.0.2.13",null,cookie),200);
  } finally {control("unpause");}
  await Promise.all([ready(a,200),ready(b,200)]);
  check(await request(b,me,"192.0.2.14",null,cookie),200);
  check(await request(a,me,"192.0.2.13",null,cookie),200);
  console.log("PASS required Redis 200-503-200");
}
main().catch(error=>{
  console.error("Redis HTTP 驗證失敗",error.code??error.name,error.stack?.split("\n").find(line=>line.includes("redis_http.cjs:"))?.trim());
  if(error.counters)console.error("RESOURCE-FAILURE",JSON.stringify(error.counters));
  if(typeof error.actual==="number") console.error("status",error.actual,error.expected);
  process.exitCode=1;
}).finally(async()=>{
  agent.destroy();
  await Promise.all(servers.map(async child=>{
    if(child.exitCode===null && child.signalCode===null){
      const exit=once(child,"exit");
      child.kill();
      await exit;
    }
  }));
});
