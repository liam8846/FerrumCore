"use strict";
const {test} = require("node:test");
const assert = require("node:assert/strict");
const {position,checkResources}=require("./http-evidence.cjs");
const meter=require("../../tests/postgres/examples/usage.cjs");

test("四模式八輪的順序同時平衡位置及相鄰模式",()=>{
  const modes=["baseline","minimal","standard","diagnostic"];
  for(const a of modes){
    const at=Array.from({length:8},(_,i)=>position(i+1,a,modes));
    for(let i=1;i<=4;i++)assert.equal(at.filter(value=>value===i).length,2);
    for(const b of modes){
      const pairs=at.filter((value,index)=>position(index+1,b,modes)===value+1);
      assert.equal(pairs.length,a===b?0:2);
    }
  }
});

test("CPU 數值需連續且資源摘要須可重算",()=>{
  const sample={cpu_ms:75,user_ms:60,kernel_ms:15,rss_start_bytes:1,rss_end_bytes:2,peak_rss_bytes:3,ticks_per_second:10000000};
  checkResources(sample,"windows");
  for(const invalid of [{cpu_ms:74},{user_ms:NaN},{kernel_ms:-1},{peak_rss_bytes:1},{ticks_per_second:100},{rss_start_bytes:0}])
    assert.throws(()=>checkResources({...sample,...invalid},"windows"));
  assert.throws(()=>checkResources({cpu_ms:null},"linux"));
  const first=meter.windows("10000\r\n20000\r\n1024\r\n");
  const end=meter.windows("20000\n40000\n2048\n");
  const times=Array(200).fill(2);
  assert.match(meter.summary(first,end,times),/active_rps=500\.00 cpu_ms_including_10_warmups=3\.000 peak_bytes=2048 user_ms=1\.000 kernel_ms=2\.000/);
  for(const invalid of [{user:0},{kernel:1},{peak:512},{frequency:100}])
    assert.throws(()=>meter.summary(first,{...end,...invalid},times));
  assert.throws(()=>meter.summary(first,end,times.slice(1)));
  assert.throws(()=>meter.summary(first,end,times.with(19,NaN)));
});

test("拒絕額外輸出、錯誤單位、遺失欄位和不安全整數",()=>{
  for(const invalid of ["n\n1\n2\n3","1\n2","1\n2\n3\n4","1\n2\n3\n\n","1\n2\n0","-1\n2\n3",
    "+1\n2\n3","1.2\n2\n3","1 2 3","1\n2\n9223372036854775807"])
    assert.throws(()=>meter.windows(invalid));
  const stat="7 (os ) thread) S 1 2 3 4 5 6 7 8 9 10 11 12 13";
  const status="Name:\tthread\nVmHWM:\t512 kB\n";
  assert.deepEqual(meter.linux(stat,status,"100\n"),{user:11,kernel:12,frequency:100,peak:524288});
  assert.throws(()=>meter.linux(stat,status,"0"));
  assert.throws(()=>meter.linux(stat,status.replace("kB","B"),"100"));
  assert.throws(()=>meter.linux("7 (os) S",status,"100"));
});

function environment(){
  return {profile:"release",format:2,features:["example","metrics","openapi"],db:false,warmup:20,
    requests_per_second:100,toolchain:"rustc 1.100.1 (...)",cargo:"cargo 1.100.1 (...)",os:"linux",
    binary:"a".repeat(40),source:"b".repeat(64),build_overrides:"c".repeat(40),memory_bytes:1024,
    modes:["baseline","minimal","standard","diagnostic"],rounds:8,requests:1000,workers:4,burst_requests:512,
    windows_per_process:1,endpoint:"POST /api/v1/greet",sample:"小明",percentile:"nearest-rank",
    per_ip_rate_per_sec:128,per_ip_burst:256,build_ms:20,executable_bytes:1,parallelism:2};
}

test("基準參數及取樣器不可缺漏或靜默變更",()=>{
  const {parameters}=require("./http-evidence.cjs");
  const env=environment();
  parameters(env,false);
  for(const [k,value] of Object.entries(env)){
    assert.throws(()=>parameters({...env,[k]:undefined},false));
    if(typeof value==="number")assert.throws(()=>parameters({...env,[k]:0},false));
  }
});

test("兩種 HTTP 並行度採等量交錯，按整批用時重算吞吐量",()=>{
  const {distribution}=require("./http2-measure.cjs");
  for(const width of [1,8]){
    const rows=[1,2,3,4].map(round=>({round,width,first:round<=2,warmups:width===1?10:40,
      samples_ns:Array(200).fill(round*1000),batches_ns:Array(200/width).fill(10000),
      cpu:{user:30,kernel:10,frequency:100,peak:4096}}));
    const stats=distribution(rows,width);
    assert.equal(stats.n,800);
    assert.equal(stats.user_ms,120);
    assert.equal(stats.kernel_ms,40);
    assert.equal(stats.p50_us,2);
    assert.equal(stats.p99_us,4);
    assert.equal(stats.active_rps,100000*width);
    for(const invalid of [{first:false},{round:2},{warmups:0},{samples_ns:[]},{batches_ns:[]},
      {samples_ns:rows[0].samples_ns.with(3,10001)},{cpu:{...rows[0].cpu,frequency:1000}}])
      assert.throws(()=>distribution([{...rows[0],...invalid},...rows.slice(1)],width));
  }
});

test("分辨原始樣本、各自處理時間與交錯量測的共同經過時間",()=>{
  const a=meter.windows("10000\n20000\n1024\n");
  const b=meter.windows("20000\n40000\n2048\n");
  const samples=Array(200).fill(2e6);
  const row=meter.measured(a,b,samples,1e9);
  assert.equal(row.active_rps,500);
  assert.equal(row.wall_rps,200);
  assert.equal(row.errors,0);
  assert.equal(row.cpu_includes_warmups,10);
  assert.deepEqual(row.cpu,{user:1,kernel:2,frequency:10000000,peak:2048});
  for(const bad of [samples.slice(1),samples.with(5,0),samples.with(9,NaN),samples.with(0,1.5)])
    assert.throws(()=>meter.measured(a,b,bad,1e9));
  assert.throws(()=>meter.measured(a,b,samples,399999999));
  for(const [key,right] of Object.entries({user:0,kernel:0,peak:512,frequency:100})){
    assert.throws(()=>meter.measured(a,{...b,[key]:right},samples,1e9),
      error=>{assert.deepEqual(error.counters,{key,left:a[key],right});return true;});
  }
});

test("持續負載須重算三十窗口並拒絕缺件、錯誤與摘要矛盾",t=>{
  const {soakReport,report}=require("./http-evidence.cjs");
  const fs=require("node:fs"),path=require("node:path");
  const root=fs.mkdtempSync(path.join(require("node:os").tmpdir(),"fc-soak-"));
  t.after(()=>fs.rmSync(root,{recursive:true,force:true}));
  const save=(file,value)=>fs.writeFileSync(path.join(root,file),JSON.stringify(value));
  save("environment.json",{...environment(),modes:["standard"],windows_per_process:30,rounds:1});
  const summary={windows:30,seconds:350,burst:5,telemetry:{dropped:0,samples:30534,metrics_bytes:512}};
  save("summary.json",summary);
  const values={p50:10,p95:10,p99:10,p999:10};
  const resources={cpu_ms:50,user_ms:40,kernel_ms:10,rss_start_bytes:5,rss_end_bytes:10,peak_rss_bytes:20,ticks_per_second:100};
  const load={requests:1000,rejections:0,seconds:10,success_per_second:100,success:1000,
    errors:0,timeouts:0,request_us:values,scheduled_us:values};
  const raw="index,status,scheduled_us,request_us,timed_out\n"+
    Array.from({length:1000},(_,i)=>i+",200,10,10,false").join("\n");
  for(let i=1;i<=30;i++){
    const folder="window-"+String(i).padStart(2,"0");
    fs.mkdirSync(path.join(root,folder));
    fs.writeFileSync(path.join(root,folder,"samples.csv"),raw);
    save(folder+"/summary.json",{window:i,load,resources});
  }
  const data=soakReport(root,false);
  assert.equal(data.n,30000);
  assert.equal(data.success_per_second,100);
  assert.equal(data.windows.length,30);
  assert.throws(()=>report(root,false));
  save("summary.json",{...summary,telemetry:{...summary.telemetry,dropped:1}});
  assert.throws(()=>soakReport(root,false));
  save("summary.json",summary);
  for(const altered of [raw.replace(",200,",",503,"),raw.replace("false","true"),raw.slice(0,-20)]){
    fs.writeFileSync(path.join(root,"window-01","samples.csv"),altered);
    assert.throws(()=>soakReport(root,false));
  }
  fs.writeFileSync(path.join(root,"window-01","samples.csv"),raw);
  save("window-01/summary.json",{window:1,resources,load:{...load,request_us:{...values,p999:1}}});
  assert.throws(()=>soakReport(root,false));
});
