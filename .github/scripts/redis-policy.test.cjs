"use strict";
const {test}=require("node:test");
const assert=require("node:assert/strict");
const {createHash,randomBytes}=require("node:crypto");
const ops=require("../../deploy/redis-quota.cjs");

function fixture() {
  const id=randomBytes(20).toString("hex");
  const epoch=randomBytes(16).toString("hex");
  const admin=Buffer.from(randomBytes(32).toString("hex"));
  const hash=createHash("sha256").update(admin).digest("hex");
  const info={
    server:"run_id:"+id+"\nredis_mode:standalone\nconfig_file:\nredis_version:8.12.2",
    replication:"role:master\nconnected_slaves:0",
    persistence:"aof_enabled:0\nrdb_bgsave_in_progress:0",
    keyspace:""
  };
  const config={port:"0","tls-port":"6379",aclfile:"",appendonly:"no",save:"",maxmemory:"33554432","maxmemory-policy":"noeviction"};
  const flags=["on"];
  const run=(command,sub,key)=>{
    if(command==="INFO" && Object.hasOwn(info,sub)) return "# "+sub+"\n"+info[sub];
    if(command==="CONFIG" && sub==="GET")return Object.entries(config).flat();
    if(command==="DBSIZE")return 0;
    if(command==="ACL" && sub==="USERS")return ["ops","default"];
    if(command==="ACL" && sub==="GETUSER" && key==="default")return ["flags",["off"]];
    if(command==="ACL" && sub==="GETUSER" && key==="ops")return ["flags",flags,"passwords",[hash]];
    throw Error("未核准的操作");
  };
  return {id,epoch,admin,run,info,flags,config};
}

test("候選節點必須在所有邏輯資料庫保持專用",()=>{
  const {id,run,info}=fixture();
  ops.initialState(run,id);
  info.keyspace="db1:keys=1,expires=0,avg_ttl=0";
  assert.throws(()=>ops.initialState(run,id),/專屬|專用/);
  info.keyspace="db0:keys=5,expires=0,avg_ttl=0";
  assert.throws(()=>ops.initialState(run,id),/空|佈建/);
});

test("缺少管理身分驗證或重用管理憑證必須在寫入前拒絕",()=>{
  const {id,run,flags,admin,epoch}=fixture();
  try{
    assert.throws(()=>ops.provision(run,{runId:id,password:admin,epoch},"first-deployment"),/憑證必須獨立/);
    flags.push("nopass");
    assert.throws(()=>ops.initialState(run,id),/管理角色/);
  }finally{admin.fill(0);}
});

test("禁止不穩定的程序識別、提前驅逐及持久化",()=>{
  const {id,run,info,config}=fixture();
  for(const [k,v] of [["port","6379"],["maxmemory-policy","allkeys-lru"],["save","60 1"],["appendonly","yes"],["aclfile","acl"]]) {
    const old=config[k];
    config[k]=v;
    assert.throws(()=>ops.initialState(run,id));
    config[k]=old;
  }
  info.server+="\nrun_id:"+id;
  assert.throws(()=>ops.initialState(run,id),/重複/);
});

test("舊主權威標記遺失或毀損時不可接受未知世代或重複世代",()=>{
  const {id,run,admin,epoch}=fixture();
  const input={runId:randomBytes(20).toString("hex"),epoch:randomBytes(16).toString("hex"),
    password:Buffer.from(randomBytes(32).toString("hex"))};
  const user="fc_"+id;
  let marker=null;
  let writes=0;
  const previous=(...args)=>{
    const [op,sub,name]=args;
    if(op==="ACL" && sub==="USERS")return writes?["default","ops"]:["default","ops",user];
    if(op==="ACL" && sub==="GETUSER" && name===user)return ["flags",["on"],"passwords",[randomBytes(32).toString("hex")]];
    if(op==="HGET" && sub===ops.authority && name==="generation")return marker;
    if(op==="HGET" && ops.quotas.includes(sub) && name==="seed")return id+":"+epoch;
    if(op==="ACL" && sub==="DELUSER")return ++writes;
    return run(...args);
  };
  try{
    assert.throws(()=>ops.fence(previous,id,input),/舊主世代/);
    assert.throws(()=>ops.fence(previous,id,input,input.epoch),/不得重用/);
    for(const invalid of ["",id+":short",input.runId+":"+epoch,"DENIED",id+":"+input.epoch]){
      marker=invalid;
      assert.throws(()=>ops.fence(previous,id,input,epoch),/舊主世代/);
    }
    assert.equal(writes,0);
    marker=null;
    assert.throws(()=>ops.fence(previous,id,input,randomBytes(16).toString("hex")),/種子衝突/);
    const proof=ops.fence(previous,id,input,epoch);
    assert.equal(writes,1);
    assert.throws(()=>ops.checkFence(proof,input.runId),/安全期限未滿/);
  }finally{admin.fill(0);input.password.fill(0);}
});

test("文件範例必須逐一完成，真實命令不得缺少、重複或由空跑代替",()=>{
  const {docCases,docCounts,docResults}=require("./redis-faults.cjs");
  const line=name=>"test crates/redis/src/driver.rs - "+name+" (line 90) ... ok\r\n";
  const summary=(n,m=0)=>"test result: ok. "+n+" passed; 0 failed; 0 ignored; 0 measured; "+m+" filtered out; finished in 1.0s\n";
  const run=docCases.map(c=>line(c[0])).join("")+summary(7);
  const initial=docCounts(()=>"# Commandstats\ncmdstat_ping:calls=1,usec=2\n");
  assert.deepEqual(initial,[1,0,0]);
  const final=[7,2,2];
  docResults(run,docCases,initial,final);
  assert.throws(()=>docCounts(()=>"# Commandstats\ncmdstat_ping:calls=1.5,usec=2\n"));
  assert.throws(()=>docResults(run+line("driver::Redis::probe"),docCases,initial,final));
  assert.throws(()=>docResults(run.slice(run.indexOf("\n")),docCases,initial,final));
  assert.throws(()=>docResults(run.replace("0 filtered","1 filtered"),docCases,initial,final));
  assert.throws(()=>docResults(run,docCases,initial,[7,2,1]));
  for(const c of docCases){
    const row=line(c[0])+summary(1,6);
    docResults(row,[c],[0,0,0],c.slice(1));
    assert.throws(()=>docResults(row,[c],initial,initial));
    assert.throws(()=>docResults(line(c[0])+summary(0),[c],initial,final));
  }
});
