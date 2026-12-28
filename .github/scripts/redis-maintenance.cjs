"use strict";
const assert=require("node:assert/strict");
const fs=require("node:fs"),path=require("node:path");
const {execFileSync,spawn,spawnSync}=require("node:child_process");
const {createHash,randomBytes}=require("node:crypto");
const {once}=require("node:events");
const {createInterface}=require("node:readline");
const {setImmediate:yieldIo}=require("node:timers/promises");

function verifyMaintenance(root) {
  const {docker,run,image}=require("./redis-fixture.cjs");
  const {node}=require("./linux-images.cjs");
  const flags=["--network","none","--cpus","1","--memory","256m","--memory-swap","256m",
    "--pids-limit","64","--cap-drop","ALL","--security-opt","no-new-privileges:true"];
  const pack="cp -L /lib/ld-musl-*.so.1 /usr/lib/libcrypto.so.3 /usr/lib/libssl.so.3 "+
    "/usr/lib/libzstd.so.1 /usr/local/bin/redis-cli /usr/local/bin/redis-server /pack/; tar -C /pack -cf - .";
  const archive=execFileSync("docker",["run","--rm",...flags,"--read-only","--tmpfs","/pack:rw,noexec,size=64m",
    "--entrypoint","sh",image,"-ec",pack],{windowsHide:true,timeout:120000,maxBuffer:64*1024*1024});
  const boot="umask 077; chmod 700 /fixture; cat > server.key; chmod 600 server.key; test ! -e /usr/bin/redis-cli; "+
    "printf '%s\\n' '#!/bin/sh' 'exec /fixture/ld-musl-*.so.1 --library-path /fixture /fixture/redis-cli \"$@\"' > /usr/bin/redis-cli; "+
    "chmod 700 /usr/bin/redis-cli; exec node /fixture/check.cjs --isolated";
  const id=run("docker",["create",...flags,"-i","--init","-w","/fixture",node,"sh","-ec",boot],{timeout:120000});
  assert.match(id,/^[a-f0-9]{64}$/);
  try {
    run("docker",["cp","-",id+":/fixture"],{stdio:"pipe",input:archive});
    docker("cp",__filename,id+":/fixture/check.cjs");
    docker("cp","deploy/redis-quota.cjs",id+":/fixture/redis-quota.cjs");
    for(const file of ["server.crt","ca.crt"])docker("cp",path.join(root,file),id+":/fixture/"+file);
    const input=fs.readFileSync(path.join(root,"server.key"));
    let result;
    try {
      result=spawnSync("docker",["start","-ai",id],{input,encoding:"utf8",windowsHide:true,timeout:180000,maxBuffer:8192});
    } finally { input.fill(0); }
    const stage=result.stderr?.match(/^stage=([a-z-]+)\s*$/)?.[1]??"unknown";
    assert.ok(result.status===0 && docker("inspect","-f","{{.State.ExitCode}} {{.State.OOMKilled}}",id)==="0 false",
      "維運 CLI 隔離驗證失敗 "+stage);
    const elapsed=result.stdout.trim().match(/^confirmed ([0-9]+)$/);
    assert.ok(elapsed && Number.isSafeInteger(Number(elapsed[1])) && Number(elapsed[1])>=65000,"未確認完整隔離期限");
    console.log("PASS Redis Linux 維運 CLI 路徑、首次佈建、復原與取消切換，elapsed_ms="+elapsed[1]);
  } finally { docker("rm","-fv",id); }
}

async function ready(child,socket) {
  const lines=createInterface({input:child.stdout,signal:AbortSignal.timeout(10000)});
  for await(const line of lines){
    if(line.includes("Ready to accept connections") && fs.existsSync(socket))return;
  }
  throw new Error("隔離節點未就緒");
}

function invoke(env,action,expected,secrets,extra={}) {
  const result=spawnSync(process.execPath,["/fixture/redis-quota.cjs",action],
    {env:{...env,...extra},timeout:90000,maxBuffer:4096});
  assert.equal(result.status,expected);
  for(const value of secrets)assert.ok(!result.stdout.includes(value) && !result.stderr.includes(value));
  if(expected===0) {
    assert.ok(result.stdout.includes(env.FERRUM_REDIS_RUN_ID));
    assert.equal(result.stderr.length,0);
  } else {
    assert.equal(result.stdout.length,0);
    assert.ok(result.stderr.includes("配額維運未完成"));
  }
}

async function prepare(run,port) {
  const directory="/fixture/node-"+port;
  fs.mkdirSync(directory,{mode:0o700});
  const socket=directory+"/ops.sock";
  const password=()=>Buffer.from(randomBytes(32).toString("hex"));
  const admin=password(),service=password();
  run.secrets.push(admin,service);
  const child=spawn(run.loader,["--library-path","/fixture","/fixture/redis-server","-"],
    {cwd:directory,stdio:["pipe","pipe","ignore"]});
  run.jobs.push(child);
  child.stdin.end(["bind 127.0.0.1","port 0","tls-port "+port,"tls-cert-file /fixture/server.crt",
    "tls-key-file /fixture/server.key","tls-ca-cert-file /fixture/ca.crt","tls-auth-clients no",
    "unixsocket "+socket,"unixsocketperm 600",'save ""',"appendonly no","maxmemory 32mb",
    "maxmemory-policy noeviction","user default reset off",
    "user ops on #"+createHash("sha256").update(admin).digest("hex")+" ~* &* +@all",""].join("\n"));
  await ready(child,socket);
  const connect=(name,secret)=>run.ops.transport("/usr/bin/redis-cli",["-s",socket,"--json"],name,secret);
  const control=connect("ops",admin);
  const id=run.ops.readInfo(control,"server").run_id;
  const env={FC_OPS_SOCKET:socket,FC_OPS_PASSWORD_FILE:directory+"/admin",
    FERRUM_REDIS_PASSWORD_FILE:directory+"/service",FERRUM_REDIS_RUN_ID:id,FERRUM_REDIS_EPOCH:randomBytes(16).toString("hex")};
  fs.writeFileSync(env.FC_OPS_PASSWORD_FILE,admin,{mode:0o600,flag:"wx"});
  fs.writeFileSync(env.FERRUM_REDIS_PASSWORD_FILE,service,{mode:0o600,flag:"wx"});
  const tool=(action,status,extra)=>invoke(env,action,status,run.secrets,extra);
  tool("inspect",0);
  tool("inspect",1,{FC_OPS_SOCKET:"/tmp/missing"});
  fs.chmodSync(env.FC_OPS_PASSWORD_FILE,0o644);
  tool("inspect",1);
  fs.chmodSync(env.FC_OPS_PASSWORD_FILE,0o600);
  fs.symlinkSync(env.FC_OPS_PASSWORD_FILE,directory+"/link");
  tool("inspect",1,{FC_OPS_PASSWORD_FILE:directory+"/link"});
  tool("first-deployment",1,{FERRUM_REDIS_PASSWORD_FILE:env.FC_OPS_PASSWORD_FILE});
  assert.equal(control("DBSIZE"),0);
  const old={FC_OLD_RUN_ID:id,FC_OLD_SOCKET:socket,FC_OLD_PASSWORD_FILE:env.FC_OPS_PASSWORD_FILE};
  return {env,old,tool,id,control,live:connect("fc_"+id,service)};
}

function fenced(previous) {
  assert.equal(previous.control("PING"),"PONG");
  assert.deepEqual(previous.control("ACL","USERS").sort(),["default","ops"]);
  assert.throws(()=>previous.live("PING"),/管理認證失敗/);
}

async function cancelled(previous,next) {
  const child=spawn(process.execPath,["/fixture/redis-quota.cjs","recover"],
    {env:{...next.env,...previous.old},stdio:"ignore"});
  try {
    const end=performance.now()+10000;
    while(previous.control("ACL","USERS").includes("fc_"+previous.id)){
      assert.ok(performance.now()<end && child.exitCode===null,"未觀察到舊角色隔離");
      await yieldIo();
    }
    fenced(previous);
    const closed=once(child,"close",{signal:AbortSignal.timeout(5000)});
    assert.ok(child.kill("SIGTERM"));
    assert.deepEqual(await closed,[null,"SIGTERM"]);
  } finally {
    if(child.exitCode===null && child.signalCode===null){
      const forced=once(child,"close",{signal:AbortSignal.timeout(5000)});
      child.kill("SIGKILL");
      await forced;
    }
  }
  fenced(previous);
  assert.equal(next.control("DBSIZE"),0);
  assert.deepEqual(next.control("ACL","USERS").sort(),["default","ops"]);
  next.tool("recover",1,previous.old);
  assert.equal(next.control("DBSIZE"),0);
  assert.deepEqual(next.control("ACL","USERS").sort(),["default","ops"]);
  assert.throws(()=>next.live("PING"),/管理認證失敗/);
}

let stage="entry";
async function isolated() {
  assert.ok(process.argv[2]==="--isolated" && process.platform==="linux" && __dirname==="/fixture");
  const loaders=fs.readdirSync(__dirname).filter(f=>/^ld-musl-[a-z0-9_]+\.so\.1$/.test(f));
  assert.equal(loaders.length,1);
  const run={ops:require("./redis-quota.cjs"),loader:path.join(__dirname,loaders[0]),secrets:[],jobs:[]};
  try {
    stage="prepare";
    const first=await prepare(run,6379),second=await prepare(run,6380);
    stage="provision";
    first.tool("first-deployment",0);
    assert.equal(first.live("ACL","WHOAMI"),"fc_"+first.id);
    first.tool("first-deployment",1);
    second.tool("recover",1);
    assert.equal(second.control("DBSIZE"),0);
    stage="recovery";
    const start=performance.now();
    second.tool("recover",0,first.old);
    const elapsed=Math.floor(performance.now()-start);
    assert.ok(elapsed>=65000);
    fenced(first);
    assert.equal(second.live("ACL","WHOAMI"),"fc_"+second.id);
    assert.equal(second.live("HGET",run.ops.authority,"generation"),second.id+":"+second.env.FERRUM_REDIS_EPOCH);
    stage="cancel";
    await cancelled(second,await prepare(run,6381));
    stage="drain";
    return elapsed;
  } finally {
    for(const secret of run.secrets)secret.fill(0);
    await Promise.all(run.jobs.map(async child=>{
      if(child.exitCode===null && child.signalCode===null){
        const done=once(child,"close",{signal:AbortSignal.timeout(5000)});
        child.kill();
        assert.deepEqual(await done,[0,null]);
      }
    }));
  }
}
function standalone() {
  const parent=fs.realpathSync(require("node:os").tmpdir());
  const root=fs.mkdtempSync(path.join(parent,"ferrum-ops-"));
  try {
    require("./redis-fixture.cjs").certificates(root);
    verifyMaintenance(root);
  } finally {
    assert.ok(fs.lstatSync(root).isDirectory() && fs.realpathSync(root)===root && path.dirname(root)===parent);
    fs.rmSync(root,{recursive:true});
  }
}

module.exports={verifyMaintenance};
if(require.main===module) {
  if(process.argv.length===2)standalone();
  else isolated().then(elapsed=>console.log("confirmed "+elapsed))
    .catch(()=>{console.error("stage="+stage);process.exitCode=1;});
}
