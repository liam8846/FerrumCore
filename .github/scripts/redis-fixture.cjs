"use strict";
const {execFileSync} = require("node:child_process");
const {randomBytes,createHash} = require("node:crypto");
const {setTimeout: delay} = require("node:timers/promises");
const assert = require("node:assert/strict");
const path = require("node:path");
const fs = require("node:fs");
const ops = require("../../deploy/redis-quota.cjs");
const image = "redis:8-alpine@sha256:7c001f908c1ff6b7cb87fabf75dce17abea4de0f4a4a1e26d94a43a7c2a4ddb2";

function run(tool,args,options={}) {
  try {
    return execFileSync(tool,args,{encoding:"utf8",timeout:30000,windowsHide:true,stdio:["ignore","pipe","pipe"],...options})?.trim();
  } catch {
    throw new Error(tool+" "+args[0]+" 執行失敗");
  }
}
const docker=(...args)=>run("docker",args);
function certificates(root) {
  const openssl=(...args)=>run("openssl",args,{cwd:root});
  for (const name of ["ca","other"]) {
    openssl("req","-newkey","rsa:3072","-nodes","-x509","-days","1","-sha256","-subj",
      "/CN=Fixture "+name,"-keyout",name+".key","-out",name+".crt");
  }
  openssl("req","-newkey","rsa:3072","-nodes","-subj","/CN=localhost","-keyout","server.key","-out","server.csr");
  fs.writeFileSync(path.join(root,"ext"),"subjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\n");
  openssl("x509","-req","-days","1","-sha256","-in","server.csr","-CA","ca.crt","-CAkey","ca.key",
    "-CAcreateserial","-extfile","ext","-out","server.crt");
}
function key() {
  return Buffer.from(randomBytes(32).toString("hex"));
}
function configuration(admin) {
  const digest=createHash("sha256").update(admin).digest("hex");
  return [
    "port 0","tls-port 6379","tls-cert-file /tmp/server.crt","tls-key-file /tmp/server.key",
    "tls-ca-cert-file /tmp/ca.crt","tls-auth-clients no","unixsocket /tmp/ops.sock","unixsocketperm 600",
    "save \"\"","appendonly no","maxmemory 32mb","maxmemory-policy noeviction",
    "user default reset off","user ops on #"+digest+" ~* &* +@all",""
  ].join("\n");
}

async function start(root,network) {
  if(network!==undefined)assert.match(network,/^[a-f0-9]{64}$/);
  const isolation=network?["--network","container:"+network]:["--publish","127.0.0.1::6379"];
  const file=name=>path.join(root,name);
  fs.mkdirSync(root,{recursive:true});
  certificates(root);
  const admin=key(),password=key();
  fs.writeFileSync(file("service.pass"),password,{mode:0o600});
  fs.writeFileSync(file("wrong.pass"),key(),{mode:0o600});
  fs.writeFileSync(file("redis.conf"),(network?"bind 127.0.0.1\n":"")+configuration(admin),{mode:0o600});
  const boot="chown redis:redis /tmp/server.key /tmp/redis.conf; chmod 600 /tmp/server.key /tmp/redis.conf; exec docker-entrypoint.sh redis-server - < /tmp/redis.conf";
  const id=run("docker",["create",...isolation,"--memory","128m","--memory-swap","128m",
    "--cpus","1","--entrypoint","sh",image,"-ec",boot],{timeout:120000});
  assert.match(id,/^[a-f0-9]{64}$/);
  const client=(user,pass)=>ops.transport("docker",["exec","-i",id,"redis-cli","-s","/tmp/ops.sock","--json"],user,pass);
  const control=client("ops",admin);
  const dispose=()=>{
    admin.fill(0);
    password.fill(0);
    docker("rm","-fv",id);
  };
  async function ready(previous) {
    const end=performance.now()+15000;
    while (performance.now()<end) {
      if (docker("inspect","-f","{{.State.Running}}",id)!=="true") throw new Error("配額容器未執行");
      if(docker("logs",id).includes("Ready to accept connections")){
        let runId;
        try { runId=ops.readInfo(control,"server").run_id; } catch { runId=undefined; }
        if(runId && runId!==previous) return runId;
      }
      await delay(80);
    }
    throw new Error("Redis TLS 啟動逾時");
  }
  try {
    for(const name of ["ca.crt","server.crt","server.key","redis.conf"]) docker("cp",file(name),id+":/tmp/"+name);
    docker("start",id);
    const runId=await ready();
    const port=()=>{
      const current=network?"6379":docker("port",id,"6379/tcp").match(/^127\.0\.0\.1:(\d+)$/)?.[1];
      assert.ok(current && Number(current)>0 && Number(current)<=65535);
      return current;
    };
    const epoch=randomBytes(16).toString("hex");
    const env={SystemRoot:process.env.SystemRoot,FERRUM_REDIS_HOST:"127.0.0.1",FERRUM_REDIS_PORT:port(),
      FERRUM_REDIS_USER:"fc_"+runId,FERRUM_REDIS_PASSWORD_FILE:file("service.pass"),FERRUM_REDIS_CA_FILE:file("ca.crt"),
      FERRUM_REDIS_RUN_ID:runId,FERRUM_REDIS_EPOCH:epoch};
    const input={runId,epoch,password};
    const provision=proof=>assert.equal(ops.provision(control,input,proof),env.FERRUM_REDIS_USER);
    const service=client(env.FERRUM_REDIS_USER,password);
    return {root,file,id,env,control,service,client,dispose,input,provision,async restart(){
      docker("restart",id);
      const restarted=await ready(runId);
      env.FERRUM_REDIS_PORT=port();
      return restarted;
    }};
  } catch (error) {
    dispose();
    throw error;
  }
}

module.exports={start,run,docker,key,ops,image,certificates};
