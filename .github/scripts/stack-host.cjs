"use strict";
const {spawn}=require("node:child_process");
const {once}=require("node:events");
const fs=require("node:fs"),path=require("node:path");
const readline=require("node:readline");
const assert=require("node:assert/strict");
const {start,ops,docker,run}=require("./redis-fixture.cjs");
const {pair}=require("./redis-faults.cjs");
const {node}=require("./linux-images.cjs");
const pg=process.env.DRILL_POSTGRES_ID;
const database=process.env.FERRUM_DB_NAME;
const assets=process.env.DRILL_ARTIFACTS;

function proof({control}) {
  for(const keys of [ops.quotas.slice(0,2),ops.quotas.slice(2,4)]){
    for(const key of keys)assert.equal(control("HLEN",key),2);
    const [left,right]=pair(control,[127,0,0,1],keys);
    assert.deepEqual(left,right);
    const [stamp,credit]=String(left[0]).split(":").map(Number);
    assert.ok(Number.isSafeInteger(stamp)&&Number.isSafeInteger(credit)&&credit>=0);
    assert.equal(left[1],stamp+60000);
  }
  console.log("PASS source and login both bound to proxy peer, dual credits and absolute expiry");
}

function inputs({env,file}){
  const read=name=>fs.readFileSync(name,"utf8");
  return Buffer.from(JSON.stringify({
    database,password:read(0),pgPass:read(process.env.FERRUM_DB_SERVICE_PASSWORD_FILE),
    pgCA:read(process.env.FERRUM_DB_CA_FILE),redisCA:read(file("ca.crt")),redisPass:read(file("service.pass")),
    run:env.FERRUM_REDIS_RUN_ID,epoch:env.FERRUM_REDIS_EPOCH
  })+"\n");
}

async function exercise(id,redis){
  const child=spawn("docker",["start","-ai",id],{windowsHide:true,stdio:["pipe","pipe","inherit"]});
  const exit=once(child,"exit");
  const deadline=setTimeout(()=>child.kill(),90000);
  let paused=false;
  const expected=["ready","example-check","fixture-grant","fixture-hold","fixture-wait","fixture-release","example-check","pause","resume","done"];
  try{
    child.stdin.on("error",()=>child.kill());
    const lines=readline.createInterface({input:child.stdout});
    const data=inputs(redis);
    child.stdin.write(data,()=>data.fill(0));
    for await(const line of lines){
      if(line!==expected.shift())throw new Error("未知的整合驗證狀態");
      if(line==="ready")console.log("PASS PostgreSQL 18 with auth 15 + example 2 migrations, two active all-feature replicas, TLS to h2c");
      if(line.startsWith("example-")||line.startsWith("fixture-")){
        const grant=path.join(process.env.DRILL_WORK,line);
        fs.writeFileSync(grant,"",{flag:"wx",mode:0o600});
        const end=performance.now()+5000;
        while(fs.existsSync(grant)){
          assert.ok(performance.now()<end);
          await require("node:timers/promises").setTimeout(10);
        }
        console.log("PASS",line);
      }
      if(line==="pause"){
        proof(redis);
        docker("pause",redis.id);
        paused=true;
      }
      if(line==="resume"){
        docker("unpause",redis.id);
        paused=false;
      }
      if(line==="done")child.stdin.end();
      else child.stdin.write(line+"\n");
    }
    assert.deepEqual(await exit,[0,null]);
    assert.equal(docker("inspect","-f","{{.State.ExitCode}}",id),"0");
    assert.equal(expected.length,0);
    console.log("PASS edge JWT and Session coexistence, revoke, mixed credential refusal, shared quotas, fail closed and recover");
  }finally{
    clearTimeout(deadline);
    if(paused)docker("unpause",redis.id);
    if(child.exitCode===null&&child.signalCode===null){child.kill();await exit;}
  }
}

async function main(){
  assert.match(pg,/^[a-f0-9]{64}$/);
  assert.match(database,/^ferrum_test_\d+_\d+$/);
  assert.equal(docker("inspect","-f","{{.State.Running}}",pg),"true");
  const redis=await start(path.join(process.env.DRILL_WORK,"redis"),pg);
  try{
    redis.provision("first-deployment");
    const command="umask 077; mkdir -p target/release; cp /server target/release/ferrumcore-server; "+
      "cp /commit-unknown-fixture.input /commit-unknown-fixture; cp /caddy.input /caddy; chmod 700 target/release/ferrumcore-server /commit-unknown-fixture /caddy; exec node /stack.cjs";
    const id=run("docker",["create","-i","--network","container:"+pg,"--cpus","2","--memory","768m",
      "--memory-swap","768m","--tmpfs","/tmp:rw,noexec,nosuid,nodev,size=32m,mode=0700",
      "--cap-drop","ALL","--cap-add","NET_BIND_SERVICE","--security-opt","no-new-privileges:true",
      "-w","/work","--entrypoint","sh",node,"-ec",command],{timeout:120000});
    assert.match(id,/^[a-f0-9]{64}$/);
    try{
      docker("cp",path.join(assets,"server"),id+":/server");
      docker("cp",path.join(assets,"commit-unknown-fixture"),id+":/commit-unknown-fixture.input");
      docker("cp",path.join(assets,"caddy"),id+":/caddy.input");
      for(const name of ["http2-evidence","http2-caddy","stack"])docker("cp",".github/scripts/"+name+".cjs",id+":/"+name+".cjs");
      docker("cp","deploy/Caddyfile",id+":/Caddyfile");
      await exercise(id,redis);
    }finally{docker("rm","-fv",id);}
  }finally{redis.dispose();}
}
main().catch(error=>{
  console.error("整合環境失敗",error.name,error.stack?.split("\n").find(row=>row.includes("stack-host.cjs:"))?.match(/:\d+:\d+/)?.[0]);
  process.exitCode=1;
});
