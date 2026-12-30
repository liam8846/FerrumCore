const fs=require("node:fs"),os=require("node:os"),path=require("node:path"),net=require("node:net");
const {spawn,spawnSync}=require("node:child_process");
const {generateKeyPairSync,randomUUID,sign}=require("node:crypto");
const assert=require("node:assert/strict");
const {once}=require("node:events");
const {setTimeout:delay}=require("node:timers/promises");
const standalone=process.argv[2]==="--standalone";
const work=standalone?fs.mkdtempSync(path.join(os.tmpdir(),"fc-jwt-")):process.env.DRILL_WORK;
const password=standalone?null:fs.readFileSync(0,"utf8");
const binary=path.resolve("target/release/ferrumcore-server"+(process.platform==="win32"?".exe":""));
const old=generateKeyPairSync("ed25519"),next=generateKeyPairSync("ed25519");
const kid=pair=>pair===old?"one":"two";
const key=pair=>({kid:kid(pair),x:pair.publicKey.export({format:"jwk"}).x});
const issuer="https://test.invalid",audience="api",jti=randomUUID(),sub="caller";
const now=Math.floor(Date.now()/1000),expires=now+240;
const entry={jti,sub,expires,scopes:["identity.read","orders.read"]};
const jwt="/api/v1/jwt/me",shared="/api/v1/identity/me";
const encode=value=>Buffer.from(JSON.stringify(value)).toString("base64url");
function token(pair,scope="identity.read"){
  const payload=encode({iss:issuer,aud:audience,sub,jti,scope,iat:now,nbf:now,exp:expires});
  const bytes=encode({alg:"EdDSA",typ:"at+jwt",kid:kid(pair)})+"."+payload;
  return "Bearer "+bytes+"."+sign(null,Buffer.from(bytes),pair.privateKey).toString("base64url");
}
const auth=token(old),rotated=token(next);
function publish(name,data){
  const file=path.join(work,name);
  const tmp=path.join(path.dirname(file),randomUUID());
  const fd=fs.openSync(tmp,"wx",0o600);
  try{fs.writeFileSync(fd,data);fs.fsyncSync(fd);}finally{fs.closeSync(fd);}
  fs.renameSync(tmp,file);
}
function grant(entries){publish("active.json",JSON.stringify({issuer,audience,entries}));}
function keys(n,pairs){publish("keys-"+n+".json",JSON.stringify({issuer,audience,keys:pairs.map(key)}));}
const unsafeProxies=["","'0.0.0.0/0'","'::/0'","'0.0.0.0/1','128.0.0.0/1'","'::/1','8000::/1'"];
function config(generation,proxies="'127.0.0.1/32'",extraHost=false){
  publish("config/default.toml",`version=1
[http]
cookies_enabled=${!standalone}
trusted_proxies=[${proxies}]
allowed_hosts=['localhost'${extraHost?",'candidate.invalid'":""}]
[modules.jwt]
enabled=true
generation=${generation}
[modules.identity]
enabled=${!standalone}
[modules.auth]
enabled=${!standalone}
concurrency=2
blocked_sha256=['${"1".repeat(64)}']
`);
}
const http=require("node:http");
const agent=new http.Agent({keepAlive:true,maxSockets:1});
let child,port,applied=0;
const failures=new Map();
function request(route,authorization,cookie,body,https=true,ip="192.0.2.1",host="localhost"){
  const headers={Host:host,"X-Forwarded-For":ip};
  if(https) headers["X-Forwarded-Proto"]="https";
  if(authorization)headers.Authorization=authorization;
  if(cookie)headers.Cookie=cookie;
  if(body)Object.assign(headers,{"Content-Type":"application/json","Content-Length":Buffer.byteLength(body),
      Origin:"https://localhost","X-CSRF-Protection":"1"});
  return new Promise((resolve,reject)=>{
    const req=http.request({host:"127.0.0.1",port,path:route,headers,agent,method:body?"POST":"GET",
      signal:AbortSignal.timeout(5000)},res=>{
      let data="";
      res.setEncoding("utf8");
      res.on("data",chunk=>{ data+=chunk;if(data.length>32768) req.destroy(new Error("回應過大")); });
      res.on("error",reject);
      res.on("end",()=>resolve({status:res.statusCode,data,headers:res.headers}));
    });
    req.on("error",reject);
    req.end(body);
  });
}
function check(result,status){
  assert.equal(result.status,status);
  assert.equal(result.headers["cache-control"],"no-store");
  assert.ok(!result.data.includes(jti)&&!result.data.includes(auth)&&!result.data.includes(rotated));
  if(status>=400){
    assert.match(result.headers["content-type"],/^application\/problem\+json/);
    const problem=JSON.parse(result.data);
    assert.equal(problem.status,status);
    assert.ok(problem.type && problem.title && problem.trace_id && problem.code);
    assert.ok(!result.headers["set-cookie"]);
  }
}
async function until(condition){
  const deadline=performance.now()+12000;
  do{
    if(child.exitCode!==null)throw new Error("服務結束");
    if(await condition())return;
    await delay(40);
  }while(performance.now()<deadline);
  throw new Error("未確認狀態");
}
async function start(){
  const socket=net.createServer().listen(0,"127.0.0.1");
  await once(socket,"listening");port=socket.address().port;
  socket.close();await once(socket,"close");
  const env={SystemRoot:process.env.SystemRoot};
  fs.mkdirSync(path.join(work,"config"));
  publish("config/default.toml","version=1\n[modules.jwt]\nenabled=false\n");
  const inspect=args=>spawnSync(binary,args,{cwd:work,env,encoding:"utf8",timeout:10000});
  assert.equal(inspect(["--check"]).status,0);
  config(1);
  assert.equal(inspect(["--check"]).status,1);
  env.FERRUM_JWT_DIRECTORY=work;
  keys(1,[old]);grant([entry]);
  if(standalone){
    for(const list of unsafeProxies) {
      config(1,list);
      const status=inspect(["--check"]);
      assert.equal(status.status,1);
      assert.match(status.stderr,/server\.argument/);
    }
    config(1);
    assert.equal(inspect(["--check"]).status,0);
  }
  if(!standalone){
    Object.assign(env,{FERRUM_POSTGRES:"required",PGHOST:"127.0.0.1"});
    for(const key of ["PORT","NAME","SERVICE_PASSWORD_FILE","CA_FILE"])
      env["FERRUM_DB_"+key]=process.env["FERRUM_DB_"+key];
    const spec=inspect(["--openapi"]);
    assert.equal(spec.status,0);
    const paths=JSON.parse(spec.stdout).paths;
    assert.equal(paths[shared].get.security.length,2);
    assert.equal(paths[jwt].get.security.length,1);
    for(const route of [shared,jwt])assert.deepEqual(paths[route].get["x-jwt-required-scopes"],["identity.read"]);
  }
  child=spawn(binary,["--port",String(port)],{cwd:work,env,stdio:["ignore","ignore","pipe"]});
  require("node:readline").createInterface({input:child.stderr}).on("line",line=>{
    if(line.includes("reload.applied")) applied++;
    if(line.includes("reload.rejected")){
      const code=line.match(/server\.[a-z_]+/)?.[0];
      failures.set(code,(failures.get(code)??0)+1);
    }
    if(line.includes("server.failed"))console.error(line.match(/server\.[a-z_]+/g));
  });
  await until(async()=>{try{return (await request("/health/ready")).status===200;}catch(e){if(e.code!=="ECONNREFUSED")throw e;}});
}
async function coexist(){
  const session=(route,authorization,cookie,body,ip="192.0.2.45")=>
    request(route,authorization,cookie,body,true,ip);
  const result=await session("/api/auth/login",null,null,JSON.stringify({username:"drill.user",password}));
  check(result,200);
  const cookie=result.headers["set-cookie"][0].split(";")[0];
  check(await session(shared,null,cookie),200);
  check(await session(shared,auth),200);
  check(await session(jwt,null,cookie),401);
  check(await session("/api/auth/me",auth),401);
  for(const [index,action] of ["login","renew","logout","logout-all"].entries()){
    for(const supplied of [null,cookie]){
      const blocked=await session("/api/auth/"+action,auth,supplied,"{}","192.0.2."+(21+index));
      check(blocked,401);
    }
    check(await session(shared,null,cookie),200);
  }
  console.log("PASS five session routes reject bearer, mixed credentials have no side effects");
  check(await session(shared,"Bearer invalid"),401);
  for(const value of [auth,"Bearer invalid"]){
    check(await session(shared,value,cookie),401);
    check(await session("/api/auth/me",value,cookie),401);
  }
  grant([]);
  check(await session(shared,auth),401);
  check(await session(shared,auth,cookie),401);
  check(await session(shared,null,cookie),200);
  publish("active.json","{");
  check(await session(shared,auth),503);
  check(await session(shared,auth,cookie),401);
  check(await session(shared,null,cookie),200);
  grant([entry]);
  check(await session("/api/auth/logout",null,cookie,"{}"),200);
  check(await session(shared,null,cookie),401);
  check(await session(shared,auth,cookie),401);
  check(await session(shared,auth),200);
  console.log("PASS mixed credentials rejected and session revoked");
}
async function scopes() {
  for(const route of standalone?[jwt]:[jwt,shared]){
    const ask=scope=>request(route,token(old,scope),null,null,true,route===jwt?"192.0.2.41":"192.0.2.42");
    check(await ask("orders.read"),403);
    check(await ask("admin"),403);
    check(await ask("identity.read orders.read"),200);
    const exceeds="identity.read admin";
    check(await ask(exceeds),403);
    grant([{...entry,scopes:[...entry.scopes,"admin"]}]);
    check(await ask(exceeds),200);
    check(await ask("admin"),403);
    grant([entry]);
    check(await ask(exceeds),403);
  }
  console.log("PASS mandatory endpoint scope and live scope ceiling checked independently");
}
async function authority() {
  const ask=()=>request(jwt,auth,null,null,true,"192.0.2.43");
  for(const invalid of [
    [sub,jti,expires,entry.scopes],{...entry,scopes:["identity.read","identity.read"]},
    {...entry,jti:"x".repeat(129)},{...entry,sub:"name with spaces"},{...entry,extra:true},
    {...entry,scopes:Array(65).fill("identity.read")}
  ]){
    grant([invalid]);
    check(await ask(),503);
  }
  for(const damaged of [
    JSON.stringify({issuer,audience,entries:[entry]}).replace('"jti":','"jti":"duplicate","jti":'),
    JSON.stringify({issuer,audience,entries:[entry]})+" ".repeat(65536),
    JSON.stringify({issuer,audience,entries:[entry]})+"\n\n"
  ]){
    publish("active.json",damaged);
    check(await ask(),503);
  }
  for(const diff of [{audience:"other"},{issuer:"other"},{entries:[{...entry,expires:expires-1}]},
    {entries:[{...entry,jti:randomUUID()}]}]){
    publish("active.json",JSON.stringify({issuer,audience,entries:[entry],...diff}));
    check(await ask(),401);
  }
  grant([entry]); check(await ask(),200);
}
async function apply(generation,proxies){
  const previous=applied;
  config(generation,proxies);
  await until(()=>applied>previous);
}
async function reject(generation,code,proxies){
  const previous=failures.get(code)??0;
  const before=applied;
  config(generation,proxies,true);
  await until(()=>(failures.get(code)??0)>previous);
  assert.equal(applied,before);
  check(await request("/health/ready"),200);
  check(await request(jwt,auth,null,null,true,"192.0.2.44","candidate.invalid"),400);
}
async function rotation(){
  if(standalone){
    keys(2,[next]);
    for(const list of unsafeProxies){
      await reject(2,"server.argument",list);
      check(await request(jwt,auth),200);check(await request(jwt,rotated),401);
      await apply(1,"'192.0.2.0/24'");
      check(await request(jwt,auth),403);
      await apply(1);
      check(await request(jwt,auth),200);
    }
    console.log("PASS no trust, whole IPv4/IPv6 families and split prefixes denied, forged proxy ignored");
  }
  keys(3,[]);
  await reject(3,"server.dependency");
  check(await request(jwt,auth),200);check(await request(jwt,rotated),401);
  keys(4,[old,next]);await apply(4);
  check(await request(jwt,auth),200);check(await request(jwt,rotated),200);
  publish("keys-5.json",JSON.stringify({issuer,audience,keys:[Object.values(key(next))]}));
  await reject(5,"server.dependency");
  check(await request(jwt,auth),200);check(await request(jwt,rotated),200);
  keys(6,[next]);await apply(6);
  check(await request(jwt,auth),401);check(await request(jwt,rotated),200);
  await reject(1,"server.argument");
  check(await request(jwt,auth),401);check(await request(jwt,rotated),200);
  console.log("PASS JWT invalid candidates keep host and keys, overlap, removal and rollback protection");
}
async function main(){
  await start();
  check(await request(jwt),401);
  const valid=await request(jwt,auth); check(valid,200);
  assert.ok(JSON.parse(valid.data).subject==="jwt.caller");
  check(await request(jwt,[auth,auth]),401);
  check(await request(jwt,auth,null,null,false),403);
  await scopes();
  await authority();
  grant([{...entry,expires:now-1}]);check(await request(jwt,auth),401);
  grant([{...entry,sub:"other"}]);check(await request(jwt,auth),401);
  grant([entry,entry]);check(await request(jwt,auth),503);
  grant([]);check(await request(jwt,auth),401);
  publish("active.json","{");check(await request(jwt,auth),503);
  grant([entry]);check(await request(jwt,auth),200);
  if(!standalone)await coexist();
  await rotation();
  const usage=require("./usage.cjs").capture(child,binary,standalone?["jwt"]:["jwt","auth","openapi"]);
  const samples=[];
  let window;
  for(let i=0;i<210;i++){
    if(i===10)window=process.hrtime.bigint();
    const start=process.hrtime.bigint();
    const answer=await request(jwt,rotated,null,null,true,"198.51.100."+(i%12+1));
    const elapsed=Number(process.hrtime.bigint()-start);
    check(answer,200);
    if(i>=10)samples.push(elapsed);
  }
  const resources=usage(standalone?"jwt-only":"jwt-session",samples,Number(process.hrtime.bigint()-window));
  const times=samples.map(t=>t/1e6).sort((a,b)=>a-b);
  console.log("PASS JWT HTTP standalone="+standalone,"n=200 ms p50",times[99].toFixed(3),"p95",times[189].toFixed(3),"p99",times[197].toFixed(3),resources);
}
main().catch(e=>{
  console.error("JWT HTTP",e.code??e.name,e.stack?.split("\n").filter(l=>l.includes("jwt_http.cjs:")));
  if(e.counters)console.error("RESOURCE-FAILURE",JSON.stringify(e.counters));
  if(typeof e.actual==="number") console.error("status",e.actual,e.expected);
  process.exitCode=1;
}).finally(async()=>{
  agent.destroy();
  if(child && child.exitCode===null && child.signalCode===null){
    const exit=once(child,"exit");child.kill();await exit;
  }
  if(standalone)fs.rmSync(work,{recursive:true,force:true});
});
