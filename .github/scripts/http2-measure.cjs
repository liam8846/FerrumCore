"use strict";
const fs=require("node:fs"),os=require("node:os");
const assert=require("node:assert/strict");
const {createHash}=require("node:crypto");
const isolated=__dirname==="/";
const usage=require(isolated?"./usage.cjs":"../../tests/postgres/examples/usage.cjs");
const total=xs=>xs.reduce((a,b)=>a+b,0);
const duration=at=>Number(process.hrtime.bigint()-at);

function distribution(rows,width) {
  assert.ok(width===1 || width===8);
  assert.equal(rows.length,4);
  assert.equal(new Set(rows.map(r=>r.round)).size,4);
  assert.equal(rows.filter(row=>row.first).length,2);
  const ns=[],active=[];
  for(const row of rows){
    assert.ok(Number.isInteger(row.round) && row.round>=1 && row.round<=4);
    assert.equal(row.width,width);
    assert.equal(row.samples_ns.length,200);
    assert.equal(row.batches_ns.length,200/width);
    assert.equal(row.warmups,width===1?10:40);
    for(const [batch,elapsed] of row.batches_ns.entries()){
      assert.ok(Number.isSafeInteger(elapsed) && elapsed>0);
      const chunk=row.samples_ns.slice(batch*width,(batch+1)*width);
      assert.ok(chunk.every(n=>Number.isSafeInteger(n) && n>0 && n<=elapsed));
    }
    assert.ok([row.cpu.user,row.cpu.kernel].every(v=>Number.isFinite(v) && v>=0));
    assert.ok(Number.isSafeInteger(row.cpu.peak) && row.cpu.peak>0);
    assert.equal(row.cpu.frequency,rows[0].cpu.frequency);
    assert.ok(Number.isSafeInteger(row.cpu.frequency) && row.cpu.frequency>0);
    ns.push(...row.samples_ns);
    active.push(...row.batches_ns);
  }
  ns.sort((a,b)=>a-b);
  const quantile=p=>ns[Math.ceil(ns.length*p/100)-1]/1000;
  return {n:ns.length,p50_us:quantile(50),p95_us:quantile(95),p99_us:quantile(99),
    active_rps:ns.length*1e9/total(active),errors:0,peak_bytes:Math.max(...rows.map(r=>r.cpu.peak)),
    user_ms:total(rows.map(r=>r.cpu.user)),kernel_ms:total(rows.map(r=>r.cpu.kernel)),
    ticks_per_second:rows[0].cpu.frequency};
}

async function pair(api,round,width) {
  const order=round<3?[0,1]:[1,0], peers=[];
  for(const i of order)peers[i]=await api.measured("run-"+[round,width,i].join("-"),i===1);
  const warmups=width===1?10:40;
  const records=peers.map((peer,i)=>({
    protocol:i?"2":"1.1",round,width,warmups,first:order[0]===i,samples_ns:[],batches_ns:[]
  }));
  const before=peers.map(p=>usage.snapshot(p.child));
  for(let batch=0;batch<(warmups+200)/width;batch++){
    for(const index of (batch+round)%2?[0,1]:[1,0]){
      const start=process.hrtime.bigint();
      const results=await Promise.all(Array.from({length:width},async(_,offset)=>{
        const ip="198.51.100."+(1+batch*width+offset);
        const sent=process.hrtime.bigint();
        const response=await peers[index].send(ip);
        return {response,elapsed:duration(sent)};
      }));
      const elapsed=duration(start);
      for(const result of results)api.check(result.response,200);
      if(batch*width>=warmups){
        records[index].samples_ns.push(...results.map(r=>r.elapsed));
        records[index].batches_ns.push(elapsed);
      }
    }
  }
  for(const [i,peer] of peers.entries())records[i].cpu=usage.difference(before[i],usage.snapshot(peer.child));
  await Promise.all(peers.map(peer=>peer.stop()));
  for(const row of records)console.log("HTTP-SAMPLES",JSON.stringify(row));
  return records;
}

async function run() {
  const api=require("./http2-evidence.cjs");
  const digest=()=>createHash("sha256").update(fs.readFileSync(api.binary)).digest("hex");
  const binary=digest(),rows=[];
  const info=file=>fs.existsSync(file)?fs.readFileSync(file,"utf8").trim():null;
  try{
    console.log("HTTP-ENV",JSON.stringify({binary,profile:"release",platform:os.platform(),arch:os.arch(),
      kernel:os.release(),cpu:os.cpus()[0]?.model,memory_bytes:os.totalmem(),node:process.version,
      features:isolated?["http2","example","jwt"]:["http2","example"],jwt_enabled:false,
      cpu_max:info("/sys/fs/cgroup/cpu.max"),memory_max:info("/sys/fs/cgroup/memory.max")}));
    for(let round=1;round<=4;round++){
      for(const width of round%2?[1,8]:[8,1]) rows.push(...await pair(api,round,width));
    }
    assert.equal(digest(),binary);
    for(const protocol of ["1.1","2"])for(const width of [1,8]){
      const selected=rows.filter(row=>row.protocol===protocol && row.width===width);
      console.log("HTTP-RESULT",JSON.stringify({protocol,width,...distribution(selected,width)}));
    }
  }finally{await api.cleanup();}
}

module.exports={distribution};
if(require.main===module)run().catch(error=>{console.error(error);process.exitCode=1;});
