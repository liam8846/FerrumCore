"use strict";
const {spawn}=require("node:child_process");
const {once}=require("node:events");
const fs=require("node:fs");
const readline=require("node:readline");
const assert=require("node:assert/strict");
const {setTimeout:delay}=require("node:timers/promises");
const {start,session,request,cleanup,work,route,body}=require("./http2-evidence.cjs");
const {fixture,connect,proxy,close}=require("./http2-caddy.cjs");
const health="/health/ready",login="/api/auth/login",shared="/api/v1/identity/me",jwt="/api/v1/jwt/me";
const lines=readline.createInterface({input:process.stdin});
const input=lines[Symbol.asyncIterator]();
const config=[
  "version=1","[runtime]","max_in_flight=8","request_timeout='1s'","[http]","cookies_enabled=true",
  "trusted_proxies=['127.0.0.1/32']","allowed_hosts=['localhost']",
  "[modules.auth]","enabled=true","concurrency=2","blocked_sha256=['"+"1".repeat(64)+"']",
  "[modules.redis]","enabled=true","source_limit=true","login_limit=true",
  "[modules.http2]","enabled=true","[modules.example]","enabled=true",
  "[modules.jwt]","enabled=true","generation=1","[modules.identity]","enabled=true",""
].join("\n");
let stage="setup";
async function confirm(event){
  console.log(event);
  assert.ok((await input.next()).value===event);
}

function environment(data){
  const file=(name,value)=>{
    const dest=work+"/"+name;
    fs.writeFileSync(dest,value,{flag:"wx",mode:0o600});
    return dest;
  };
  return {FERRUM_POSTGRES:"required",PGHOST:"127.0.0.1",FERRUM_DB_PORT:"5432",FERRUM_DB_INSTANCES:"2",FERRUM_DB_ACQUIRE_TIMEOUT_MS:"3000",FERRUM_DB_NAME:data.database,
    FERRUM_DB_SERVICE_PASSWORD_FILE:file("pg.pass",data.pgPass),FERRUM_DB_CA_FILE:file("pg.crt",data.pgCA),
    FERRUM_REDIS_HOST:"127.0.0.1",FERRUM_REDIS_PORT:"6379",FERRUM_REDIS_USER:"fc_"+data.run,
    FERRUM_REDIS_RUN_ID:data.run,FERRUM_REDIS_EPOCH:data.epoch,FERRUM_REDIS_CA_FILE:file("redis.crt",data.redisCA),
    FERRUM_REDIS_PASSWORD_FILE:file("redis.pass",data.redisPass),FERRUM_JWT_DIRECTORY:work};
}

async function probe(origin,status){
  const began=performance.now(),deadline=began+10000;
  do{
    const result=await request(origin,"127.0.0.1",{":path":health,":method":"GET"},"");
    if(result.status===status){
      assert.ok(performance.now()<=deadline);
      console.error("readiness",status,"ms",Math.ceil(performance.now()-began));
      return;
    }
    assert.equal(result.status,status===503?200:503);
    await delay(25);
  }while(performance.now()<deadline);
  throw Error("依賴未復原");
}

function sender(channel,edge){
  return async (path,expected,headers={},payload="")=>{
    const base={":path":path,":method":payload?"POST":"GET",origin:"https://localhost",
      "x-forwarded-proto":edge?"http":"https","x-csrf-protection":"1",...headers};
    const result=await request(channel,edge?"192.0.2.66":"127.0.0.1",base,payload);
    assert.equal(result.status,expected);
    assert.equal(result.headers["cache-control"],"no-store");
    assert.equal(result.headers.server,undefined);
    assert.ok(result.headers["strict-transport-security"]);
    if(expected>=400){
      assert.match(result.headers["content-type"],/^application\/problem\+json/);
      const problem=JSON.parse(result.text);
      assert.ok(problem.type&&problem.code&&problem.title&&problem.trace_id&&problem.status===expected);
      assert.equal(result.headers["set-cookie"],undefined);
    }
    if(expected===429)assert.equal(result.headers["retry-after"],"1");
    return result;
  };
}

async function account(edge,second,password){
  stage="shared-login";
  const begin=performance.now();
  const signed=await edge(login,200,{},JSON.stringify({username:"drill.user",password}));
  const raw=signed.headers["set-cookie"]?.at(0);
  assert.ok(raw?.startsWith("__Host-session=")&&raw.includes("Secure")&&raw.includes("HttpOnly"));
  for(let i=0;i<5;i++)await (i%2===0?second:edge)(login,i===4?429:422,{},"{}");
  assert.ok(performance.now()-begin<1000);
  const cookie=raw.split(";")[0];
  assert.ok(!signed.text.includes(password)&&!signed.text.includes(cookie));
  return cookie;
}

async function commitUnknown(env){
  stage="fixture-grant";
  await confirm("fixture-grant");
  stage="fixture-hold";
  await confirm("fixture-hold");
  const child=spawn("/commit-unknown-fixture",[],{
    env:{...process.env,...env},stdio:["pipe","pipe","inherit"],windowsHide:true
  });
  const exited=once(child,"exit");
  const output=readline.createInterface({input:child.stdout});
  const rows=output[Symbol.asyncIterator]();
  try{
    child.stdin.on("error",()=>child.kill());
    stage="fixture-wait";
    await confirm("fixture-wait");
    assert.equal((await rows.next()).value,"response");
    stage="fixture-release";
    await confirm("fixture-release");
    child.stdin.end("released\n");
    assert.equal((await rows.next()).value,"done");
    assert.ok((await rows.next()).done);
    assert.deepEqual(await exited,[0,null]);
  }finally{
    output.close();
    if(child.exitCode===null&&child.signalCode===null){child.kill();await exited;}
  }
}

async function exercise(edge,second,origins,pass,keys,env){
  stage="boundary";
  await edge(health,404);
  stage="example-stateless";
  const greet=await edge(route,200,{},body);
  assert.ok(JSON.parse(greet.text).message.includes("sample"));
  await confirm("example-check");
  await commitUnknown(env);
  await confirm("example-check");
  const cookie=await account(edge,second,pass);
  const {authorization,revoke}=keys;
  stage="coexistence";
  const identities=await Promise.all([
    edge(shared,200,{authorization}),second(shared,200,{cookie}),edge(jwt,200,{authorization}),
    edge(shared,401,{cookie,authorization}),edge(shared,401,{cookie,authorization:"Bearer invalid"}),
    edge(jwt,401,{cookie}),edge("/api/auth/me",401,{authorization})
  ]);
  assert.equal(JSON.parse(identities.at(0).text).subject,"jwt.proxy");
  assert.ok(!JSON.parse(identities.at(1).text).subject.startsWith("jwt."));
  assert.equal(JSON.parse(identities.at(2).text).subject,"jwt.proxy");
  stage="quota-offline";
  await confirm("pause");
  await edge(shared,503,{authorization});
  await second(shared,503,{cookie});
  await Promise.all(origins.map(origin=>probe(origin,503)));
  await edge(shared,503,{cookie});
  await second(shared,503,{authorization});
  stage="quota-recovery";
  await confirm("resume");
  await Promise.all(origins.map(origin=>probe(origin,200)));
  await edge(shared,200,{authorization});
  await second(shared,200,{cookie});
  stage="revocation";
  revoke();
  await second(jwt,401,{authorization});
  await edge(shared,401,{authorization});
  await edge(shared,200,{cookie});
  await edge("/api/auth/logout",200,{cookie},"{}");
  await second(shared,401,{cookie});
  await edge(shared,401,{cookie});
}

async function run(){
  const data=JSON.parse((await input.next()).value);
  const env=environment(data);
  const keys=fixture();
  stage="origins";
  const first=await start("first",config,env);
  const second=await start("second",config,env);
  const a=await session(first),b=await session(second);
  await Promise.all([probe(a,200),probe(b,200)]);
  stage="edge";
  const caddy=proxy(first);
  let s;
  try{
    s=await connect(caddy);
    await confirm("ready");
    await exercise(sender(s,true),sender(b,false),[a,b],data.password,keys,env);
  }finally{
    s?.destroy();
    await close(caddy);
  }
}
run().finally(async()=>{lines.close();await cleanup();}).then(()=>console.log("done")).catch(error=>{
  const row=error.stack?.split("\n").find(line=>line.includes("/stack.cjs:"))?.match(/:\d+:\d+/)?.[0];
  const status=Number.isInteger(error.actual)?error.actual:undefined;
  console.error("整合測試失敗",stage,row,error.name,status);
  process.exitCode=1;
});
