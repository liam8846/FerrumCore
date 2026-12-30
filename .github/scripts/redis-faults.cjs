"use strict";
const {createHash} = require("node:crypto");
const {spawn} = require("node:child_process");
const {once} = require("node:events");
const {setTimeout: delay} = require("node:timers/promises");
const readline = require("node:readline");
const net = require("node:net");
const path = require("node:path");
const assert = require("node:assert/strict");
const {ops,run,start} = require("./redis-fixture.cjs");
const binary=path.resolve("target/release/examples/redis_check"+(process.platform==="win32"?".exe":""));
const [sourceA,sourceB,loginA,loginB]=ops.quotas;
const decode="local field=string.gsub(ARGV[1],'..',function(s) return string.char(tonumber(s,16)) end) ";
const hash=ip=>createHash("sha256").update(Buffer.from(ip)).digest("hex");
const invoke=(env,action)=>run(binary,[action],{env,timeout:8000});
function pair(control,ip,keys=[loginA,loginB]){
  const script=decode+"local function value(key) return {redis.call('HGET',key,field),redis.call('HPEXPIRETIME',key,'FIELDS',1,field)[1]} end return {value(KEYS[1]),value(KEYS[2])}";
  return control("EVAL",script,2,...keys,hash(ip));
}
function confirmed(control,ip,keys,balance) {
  const [a,b]=pair(control,ip,keys);
  assert.deepEqual(a,b);
  const [time,credit] = String(a[0]).split(":").map(Number);
  if (typeof balance === "function") assert.ok(balance(credit));
  else assert.equal(credit,balance);
  assert.equal(a[1],time+60000);
  return a;
}
function capacity(node) {
  const {control}=node;
  const counts=[sourceA,sourceB].map(key=>control("HLEN",key));
  assert.deepEqual(counts,[16385,16385]);
  const sizes = [sourceA,sourceB].map(key=>control("MEMORY","USAGE",key,"SAMPLES",0));
  assert.ok(sizes.every(n=>Number.isSafeInteger(n)&&n>0));
  const first=confirmed(control,[0,0,0,0],[sourceA,sourceB],31000);
  const last=confirmed(control,[0,0,63,255],[sourceA,sourceB],31000);
  assert.deepEqual(pair(control,[127,0,0,1],[sourceA,sourceB]),[[null,-2],[null,-2]]);
  const memory=ops.readInfo(control,"memory");
  assert.equal(memory.maxmemory_policy,"noeviction");
  assert.ok(Number(memory.used_memory)<Number(memory.maxmemory));
  console.log("REDIS MEMORY identities=16384 newcomer_rejected=1 first_bytes="+sizes[0]+" second_bytes="+sizes[1]+
    " both_bytes="+(sizes[0]+sizes[1])+" used_bytes="+memory.used_memory+" peak_bytes="+memory.used_memory_peak+
    " limit_bytes="+memory.maxmemory);
  return {first:first[1],last:last[1]};
}

async function jointCapacity(dir) {
  const node=await start(dir);
  try {
    node.provision("first-deployment");
    const {control,env}=node;
    for(const key of ops.quotas) assert.equal(control("HLEN",key),1);
    const before=ops.readInfo(control,"stats");
    assert.equal(before.evicted_keys,"0");
    run(binary,["joint-capacity"],{env,timeout:65000});
    const sizes=ops.quotas.map(key=>control("MEMORY","USAGE",key,"SAMPLES",0));
    assert.ok(sizes.every(n=>Number.isSafeInteger(n)&&n>0));
    confirmed(control,[0,0,0,0],[sourceA,sourceB],31000);
    // Refills accrue in milliseconds between debits. A full token costs 1000 units.
    confirmed(control,[0,0,0,0],[loginA,loginB],
      credit => Number.isInteger(credit) && credit >= 0 && credit < 1000);
    for(const keys of [[sourceA,sourceB],[loginA,loginB]]) {
      assert.deepEqual(pair(control,[127,0,0,1],keys),[[null,-2],[null,-2]]);
    }
    const stats=ops.readInfo(control,"stats");
    const mem=ops.readInfo(control,"memory");
    assert.equal(stats.evicted_keys,"0");
    assert.equal(mem.maxmemory_policy,"noeviction");
    const limit=Number(mem.maxmemory), peak=Number(mem.used_memory_peak);
    assert.equal(limit,33554432);
    const hashes=sizes.reduce((a,b)=>a+b,0);
    assert.ok(hashes<Number(mem.used_memory)&&Number(mem.used_memory)<=peak&&peak<limit);
    const counts=ops.quotas.map(key=>control("HLEN",key));
    assert.deepEqual(counts,[16385,16385,16385,16385]);
    console.log("JOINT identities=16384 source_newcomer_rejected=1 login_newcomers_rejected=16 replicas=2 evictions=0 hash_bytes="+sizes.join(",")+
      " sum="+hashes+" used_bytes="+mem.used_memory+" peak_bytes="+peak+" limit_bytes="+limit);
  } finally {
    node.dispose();
  }
}

function verifyExpiry(node,event,times) {
  const {control}=node;
  const keys=[sourceA,sourceB];
  const until=performance.now()+12000;
  const stats="local t=redis.call('TIME') return {tonumber(t[1])*1000+math.floor(t[2]/1000),redis.call('HLEN',KEYS[1]),redis.call('HLEN',KEYS[2])}";
  const current=()=>control("EVAL",stats,2,...keys);
  const ip=[127,0,0,1];
  let [now,a,b]=current();
  assert.ok(now>=times.first);
  if(event==="uneven") {
    assert.deepEqual(pair(control,ip,keys),[[null,-2],[null,-2]]);
    console.log("PASS pre-debit count mismatch after expiry, neither copy charged");
    return;
  }
  const admitted=confirmed(control,ip,keys,31000);
  assert.ok(Number(admitted[0].split(":")[0])>=times.first);
  while((a!==2||b!==2)&&performance.now()<until) [now,a,b]=current();
  assert.deepEqual([a,b],[2,2]);
  assert.ok(now>=times.last);
  assert.deepEqual(confirmed(control,ip,keys,31000),admitted);
  console.log("PASS both copies reclaimed 16384 fields and retained exactly one new debit");
}

async function lostReplies(node) {
  const sockets = new Set();
  let suppress=false,blocked=0;
  const proxy=net.createServer(socket=>{
    const upstream=net.connect({host:"127.0.0.1",port:Number(node.env.FERRUM_REDIS_PORT)});
    for(const stream of [socket,upstream]){
      sockets.add(stream);
      stream.on("error",()=>stream.destroy());
      stream.on("close",()=>{
        sockets.delete(stream);
        socket.destroy();
        upstream.destroy();
      });
    }
    socket.pipe(upstream);
    upstream.on("data",chunk=>{
      if(suppress) blocked+=chunk.length;
      else socket.write(chunk);
    });
  }).listen(0,"127.0.0.1");
  await once(proxy,"listening");
  const env={...node.env,FERRUM_REDIS_PORT:String(proxy.address().port)};
  const child=spawn(binary,["unknown"],{env,stdio:["pipe","pipe","inherit"],windowsHide:true,timeout:25000});
  const exit=once(child,"close");
  const expected=["suppress","verify","suppress","cancel","verify","retired"];
  const observed=[];
  const ip=index=>[192,0,2,89+index];
  try {
    for await (const event of readline.createInterface({input:child.stdout})){
      assert.equal(event,expected.shift());
      if(event==="suppress"){
        suppress=true;
        blocked=0;
      }else if(event==="cancel"){
        const until=performance.now()+900;
        while(!blocked && performance.now()<until) await delay(1);
        assert.ok(blocked>0);
        observed.push(confirmed(node.control,ip(1),undefined,4000));
      }else if(event==="verify"){
        assert.ok(blocked>0);
        if(!observed.length) observed.push(confirmed(node.control,ip(0),undefined,4000));
        suppress=false;
      }else if(event==="retired"){
        assert.equal(observed.length,2);
        for(const [index,prior] of observed.entries()){
          assert.deepEqual(confirmed(node.control,ip(index),undefined,4000),prior);
        }
      }
      child.stdin.write("ok\n");
    }
    assert.equal((await exit)[0],0);
    assert.equal(expected.length,0);
    console.log("PASS TLS dropped reply and cancelled waiter, 2 single debits, 3 connections, 2 unknown after retirement");
  }finally{
    if(child.exitCode===null) child.kill();
    for(const socket of sockets) socket.destroy();
    proxy.close();
  }
}

function permissions(node) {
  const {service,control,env,input}=node;
  const user=env.FERRUM_REDIS_USER;
  assert.equal(service("ACL","WHOAMI"),user);
  for(const command of [["INFO"],["INFO","server"],["INFO","server","all"],["CONFIG","GET","*"],
    ["CONFIG","SET","maxmemory-policy","noeviction"],["ACL","LIST"],["ACL","SETUSER","test","off"],
    ["HSETEX",ops.authority,"FIELDS","1","generation","invalid"],["HGET","unknown","field"],
    ["HSETEX","ferrum:quota:v3:unused","FIELDS","1","field","invalid"],
    ["HDEL",sourceA,"seed"],["HRANDFIELD",sourceA,"1"]]){
    assert.equal(service(...command),"DENIED");
  }
  const attempt="local v=redis.pcall('HSETEX',KEYS[1],'FIELDS',1,'generation','invalid') return type(v)=='table' and v.err and 1 or 0";
  assert.equal(service("EVAL",attempt,1,ops.authority),1);
  assert.equal(control("HGET",ops.authority,"generation"),input.runId+":"+input.epoch);
  assert.equal(control("DBSIZE"),5);
  invoke({...env,FERRUM_REDIS_EPOCH:input.epoch==="0".repeat(32)?"1".repeat(32):"0".repeat(32)},"unready");
  assert.equal(control("HLEN",loginA),1);
  console.log("PASS no INFO, CONFIG, ACL management, undeclared keys or direct/script authority writes");
}

function fault(control,key,mutate,verify) {
  const backup="isolated:original";
  assert.equal(control("COPY",key,backup),1);
  try {mutate();verify();} finally {assert.equal(control("RENAME",backup,key),"OK");}
}

function corruptions(node) {
  const {env,control}=node;
  const ip=[192,0,2,88];
  invoke(env,"take");
  const baseline=confirmed(control,ip,undefined,4000);
  const deny=()=>invoke(env,"deny");
  const unhealthy=()=>{deny();invoke(env,"unready");};
  const intact=()=>assert.deepEqual(confirmed(control,ip,undefined,4000),baseline);
  const marker=control("HGET",ops.authority,"generation");
  fault(control,ops.authority,()=>assert.equal(control("HDEL",ops.authority,"generation"),1),()=>{
    assert.equal(node.service("HSETEX",ops.authority,"FIELDS","1","generation",marker),"DENIED");
    unhealthy();
    assert.equal(control("EXISTS",ops.authority),0);
  });
  assert.equal(control("HGET",ops.authority,"generation"),marker);
  assert.equal(node.service("HSETEX",ops.authority,"FIELDS","1","generation","invalid"),"DENIED");
  fault(control,ops.authority,()=>assert.equal(control("HSET",ops.authority,"generation","invalid"),0),unhealthy);
  intact();
  for(const key of [loginA,loginB]){
    fault(control,key,()=>assert.equal(control("DEL",key),1),unhealthy);
    fault(control,key,()=>assert.equal(control("EVAL",decode+"return redis.call('HDEL',KEYS[1],field)",1,key,hash(ip)),1),unhealthy);
    intact();
  }
  const partial=decode+"local v=redis.call('HGET',KEYS[1],field) local next=string.gsub(v,':4000$',':3000') "+
    "redis.call('HSETEX',KEYS[1],'PXAT',ARGV[2],'FIELDS',1,field,next) "+
    "local failed=redis.pcall('HSETEX',KEYS[2],'PXAT','invalid','FIELDS',1,field,next) return failed.err and 1 or 0";
  fault(control,loginA,()=>{
    assert.equal(control("EVAL",partial,2,loginA,loginB,hash(ip),baseline[1]),1);
    const [a,b]=pair(control,ip);
    assert.notEqual(a[0],b[0]);
    assert.equal(a[1],b[1]);
  },()=>{
    const before=pair(control,ip);
    deny();
    assert.deepEqual(pair(control,ip),before);
  });
  intact();
  fault(control,loginA,()=>{
    const expiryFault=decode+"return redis.call('HSETEX',KEYS[1],'PXAT',ARGV[2],'FIELDS',1,field,ARGV[3])";
    assert.equal(control("EVAL",expiryFault,1,loginA,hash(ip),baseline[1]+1,baseline[0]),1);
    const [a,b]=pair(control,ip);
    assert.equal(a[0],b[0]);
    assert.notEqual(a[1],b[1]);
  },()=>{
    const before=pair(control,ip);
    deny();
    assert.deepEqual(pair(control,ip),before);
  });
  intact();
  assert.equal(control("CONFIG","SET","maxmemory","1"),"OK");
  try { deny(); } finally { assert.equal(control("CONFIG","SET","maxmemory","33554432"),"OK"); }
  intact();
  invoke(env,"take");
  const prior=pair(control,ip);
  assert.equal(control("ACL","SETUSER",env.FERRUM_REDIS_USER,"clearselectors"),"OK");
  assert.equal(node.service("ACL","WHOAMI"), env.FERRUM_REDIS_USER);
  assert.equal(node.service("HGET",ops.authority,"generation"),"DENIED");
  unhealthy();
  assert.deepEqual(pair(control,ip),prior);
  console.log("PASS marker mismatch, copy loss, value/expiry divergence, partial write, noeviction OOM, revoked ACL");
}

async function activeFence(root,candidate) {
  const node=await start(path.join(root,"live-writers"));
  try {
    const {control,input,env}=node;
    node.provision("first-deployment");
    for(const bad of [{epoch:input.epoch},{password:input.password}]){
      assert.throws(()=>ops.fence(control,input.runId,{...candidate,...bad}),/不得重用/);
      assert.equal(node.service("ACL","WHOAMI"),env.FERRUM_REDIS_USER);
    }
    const child=spawn(binary,["fence"],{env,stdio:["pipe","pipe","inherit"],windowsHide:true,timeout:35000});
    const exit=once(child,"close");
    const expected=["active","fenced"];
    let before;
    const balances=()=>[101,102].map(id=>confirmed(control,[192,0,2,id],undefined,4000));
    try{
      for await(const event of readline.createInterface({input:child.stdout})){
        assert.equal(event,expected.shift());
        if(event==="active"){
          before=balances();
          assert.equal(control("HDEL",ops.authority,"generation"),1);
          assert.throws(()=>ops.fence(control,input.runId,candidate),/舊主世代/);
          assert.throws(()=>ops.fence(control,input.runId,candidate,candidate.epoch),/不得重用/);
          assert.equal(node.service("ACL","WHOAMI"),env.FERRUM_REDIS_USER);
          const receipt=ops.fence(control,input.runId,candidate,input.epoch);
          assert.throws(()=>ops.checkFence(receipt,candidate.runId),/安全期限未滿/);
        }else{
          assert.deepEqual(balances(),before);
          rejectedByAcl(control,env);
        }
        child.stdin.write("ok\n");
      }
      assert.equal((await exit)[0],0);
      assert.equal(expected.length,0);
    }finally{
      if(child.exitCode===null && child.signalCode===null){
        child.kill();
        await exit;
      }
    }
    console.log("PASS two live TLS writers fenced, missing authority requires recorded previous epoch, balances unchanged, credential and epoch reuse denied");
  }finally{node.dispose();}
}

function otherDatabase(control,runId) {
  ops.initialState(control,runId);
  assert.equal(control("SET","isolated:other","1"),"OK");
  assert.equal(control("MOVE","isolated:other",1),1);
  assert.equal(control("DBSIZE"),0);
  assert.throws(()=>ops.initialState(control,runId),/專屬/);
  console.log("PASS empty DB0 with occupied DB1 rejected");
}

function rejectedByAcl(control,env) {
  const failures=()=>{
    const count=Number(ops.readInfo(control,"stats").acl_access_denied_auth);
    assert.ok(Number.isSafeInteger(count) && count>=0,"缺少 Redis ACL 認證計數");
    return count;
  };
  const before=failures();
  invoke(env,"reject");
  assert.equal(failures(),before+1,"必須透過 TLS 到達目前節點且只拒絕一次認證");
}

async function continuity(previous,root) {
  const next=await start(path.join(root,"replacement"));
  try {
    const {env,control,input}=next;
    assert.notEqual(input.runId,previous.input.runId);
    assert.notEqual(input.epoch,previous.input.epoch);
    ops.initialState(control,input.runId);
    assert.throws(()=>next.provision({observed:0}),/隔離證明/);
    const proof=ops.fence(previous.control,previous.input.runId,input);
    assert.throws(()=>next.provision(proof),/安全期限未滿/);
    assert.equal(control("DBSIZE"),0);
    rejectedByAcl(previous.control,previous.env);
    rejectedByAcl(control,env);
    assert.throws(()=>ops.checkFence(undefined,input.runId),/隔離證明/);
    await activeFence(root,input);
    while(performance.now()-proof.observed<ops.safetyMs) await delay(Math.ceil(ops.safetyMs-(performance.now()-proof.observed)));
    assert.throws(()=>ops.provision(control,{...input,epoch:previous.input.epoch},proof),/不得重用/);
    assert.throws(()=>ops.provision(control,{...input,password:previous.input.password},proof),/不得重用/);
    assert.equal(control("DBSIZE"),0);
    next.provision(proof);
    assert.throws(()=>next.provision(proof),/隔離證明/);
    invoke(env,"take");
    rejectedByAcl(control,{...env,FERRUM_REDIS_USER:previous.env.FERRUM_REDIS_USER,FERRUM_REDIS_RUN_ID:previous.input.runId});
    const elapsed=Math.floor(performance.now()-proof.observed);
    assert.ok(elapsed>=65000);
    const restarted=await next.restart();
    assert.notEqual(restarted,input.runId);
    assert.equal(control("DBSIZE"),0);
    assert.ok(!control("ACL","USERS").includes(env.FERRUM_REDIS_USER));
    rejectedByAcl(control,env);
    otherDatabase(control,restarted);
    console.log("PASS fenced cutover elapsed_ms="+elapsed+" stale role, missing proof, reused receipt and restart denied");
  } finally { next.dispose(); }
}
const examples = [
  ["driver::Redis::connect",1,0,0],
  ["driver::Redis::probe",2,0,0],
  ["driver::Redis::close",1,0,0],
  ["driver::quota::Redis::check_quota",1,1,0],
  ["driver::quota::Redis::admit",1,1,2],
];
function docCounts(control) {
  const info=ops.readInfo(control,"commandstats");
  return ["ping","eval","hsetex"].map(name=>{
    const value=info["cmdstat_"+name];
    if(value===undefined)return 0;
    const match=/^calls=(\d+),/.exec(value);
    assert.ok(match && Number.isSafeInteger(Number(match[1])),"文件範例命令計數無效");
    return Number(match[1]);
  });
}
function docResults(text,cases,before,after) {
  const names=[...text.matchAll(/^test [^ \r\n]+ - (driver::(?:quota::)?Redis::\w+) \(line \d+\) \.\.\. ok\r?$/gm)].map(m=>m[1]);
  assert.deepEqual(names.sort(),cases.map(x=>x[0]).sort(),"文件操作缺失或重複");
  const counts=[...text.matchAll(/^test result: ok\. (\d+) passed; 0 failed; 0 ignored; 0 measured; (\d+) filtered out;/gm)];
  assert.ok(counts.length>0 && counts.reduce((sum,c)=>sum+Number(c[1]),0)>=cases.length);
  if(cases.length===1) {
    assert.equal(counts.reduce((sum,c)=>sum+Number(c[1]),0),1);
  }else{
    assert.ok(counts.every(c=>Number(c[2])===0),"完整文件測試不可略過");
  }
  assert.deepEqual(after.map((n,i)=>n-before[i]),[1,2,3].map(i=>cases.reduce((sum,c)=>sum+c[i],0)),
    "文件操作缺乏真實 Redis 命令證據");
}
module.exports={docCases:examples,docCounts,docResults,confirmed,binary,pair,capacity,jointCapacity,verifyExpiry,lostReplies,permissions,corruptions,continuity,invoke};
