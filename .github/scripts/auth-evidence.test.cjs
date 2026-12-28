const { test } = require("node:test");
const assert = require("node:assert/strict");
const { benchmark, lifecycle, milestones, diagnostics } = require("./auth-evidence.cjs");

function samples() {
  const rows = [];
  const add = (name, count) => rows.push(name + " n=" + count + " us p50=10 p95=15 p99=20");
  for (const parallel of ["true", "false"])
    for (const kind of ["wrong", "absent", "cooling", "disabled"])
      add("timing." + kind + " parallel=" + parallel, 200);
  add("validate.baseline", 100);
  add("validate.same_account_hold_50ms", 100);
  for (const size of [1024, 4096]) {
    for (const phase of ["after", "before", "during"])
      add("reload." + phase + " target=" + size + " sources=" + (size + 1), 200);
    for (let index = 0; index < 4; index++)
      rows.push("publication target=" + size + " batch=" + index + " us=512000");
  }
  return rows;
}

test("require complete independent samples and publication observations", () => {
  const rows = samples();
  assert.equal(benchmark(rows).ok, true);
  assert.equal(benchmark(rows.map(x => x.replace("us=512000", "us=5000000"))).ok, true);
  assert.equal(benchmark(rows.map(x => x.replace("us=512000", "us=5000001"))).ok, false);
  assert.equal(benchmark(rows.slice(1)).ok, false);
  assert.equal(benchmark(rows.slice(0, -1)).ok, false);
  assert.equal(benchmark([rows[1], ...rows.slice(1)]).ok, false);
  assert.equal(benchmark([...rows, rows.at(-1)]).ok, false);
  for (const [from, to] of [["n=200", "n=100"], ["p95=15", "p95=5"], ["sources=4097", "sources=1024"]])
    assert.equal(benchmark(rows.map(row => row.replace(from, to))).ok, false);
});

test("only preserve approved records on failure", () => {
  const sequence = milestones.map(line => {
    if (line.endsWith("elapsed ms")) return line + " 310";
    if (line === "log scan no markers") return line + " events 172 edge 91";
    return line;
  });
  assert.equal(lifecycle(sequence).ok, true);
  assert.equal(lifecycle(sequence.slice(1)).ok, false);
  assert.equal(lifecycle(sequence.filter(line => line !== "PASS reload config.invalid_value")).ok, false);
  assert.equal(lifecycle(sequence.map(line => line.replace("server.invalid_route", "server.unstable_source"))).ok, false);
  assert.equal(lifecycle([...sequence].reverse()).ok, false);
  for (const unexpected of [
    "PASS reload server.unstable_source",
    "graceful drain locked request 503 elapsed ms 5000",
    "log scan no markers events 2x edge 3",
  ]) assert.equal(lifecycle([...sequence, unexpected]).ok, false);
  const marker = "private-fixture";
  assert.deepEqual(diagnostics(["FAIL delivery exit=1 " + marker, "log scan FAIL " + marker]),
    ["delivery", "lifecycle", "hygiene"]);
  for (const result of [
    lifecycle([...sequence, "FAIL " + marker]),
    lifecycle(sequence.map(line => line + marker)),
    benchmark([...samples(), "timing." + marker + " n=200 us p50=1 p95=2 p99=3"]),
  ]) {
    assert.equal(result.ok, false);
    assert.equal(JSON.stringify(result).includes(marker), false);
  }
});

function intervals() {
  const lines=samples();
  const durations=[];
  for(const row of lines){
    const match=/^(.+) n=(\d+) us /.exec(row);
    if(!match)continue;
    const n=+match[2];
    const times=Array.from({length:n},(_,i)=> i<n/2?10000:i<n*0.95?15999:20001);
    durations.push("samples "+match[1]+" ns=["+times.join(", ")+"]");
  }
  const metrics={cpu_ms:40,user_ms:30,kernel_ms:10,ticks_per_second:100,rss_start_bytes:2,rss_end_bytes:3,peak_rss_bytes:4};
  const names=["timing.true","timing.false","validate",...[1024,4096].flatMap(target=>
    ["before","during","after"].map(p=>"reload."+target+"."+p))];
  const grouped=names.map(name=>"resources "+name+" n="+(name.startsWith("timing")?800:200)+" elapsed_ns="+(name.startsWith("reload.")?3000000000:1000000000)+" "+JSON.stringify(metrics));
  return [...lines,...durations,...grouped];
}

test("逐筆重算分位數、驗證資源區間且失敗不保留未核准欄位",()=>{
  const {measured}=require("./auth-evidence.cjs");
  const rows=intervals();
  const result=measured(rows,"linux");
  assert.ok(result.ok);
  assert.equal(Object.keys(result.samples_ns).length,16);
  assert.equal(Object.keys(result.resources).length,9);
  assert.equal(result.resources["timing.true"].rps,800);
  assert.equal(result.resources.validate.rps,200);
  const win=rows.map(s=>s.replace('"ticks_per_second":100','"ticks_per_second":10000000'));
  assert.ok(measured(win,"win32").ok);
  for(const wrong of [rows.slice(0,-1),rows.toSpliced(24,1),[...rows,rows[24]],[...rows,rows.at(-1)],
    [...rows,"samples invalid ns=[]"],[...rows,"resources invalid"],...[
      ["p95=15","p95=16"],["10000, ",""],["10000, ","0, "],['"kernel_ms":10','"kernel_ms":20'],
      ['"peak_rss_bytes":4','"peak_rss_bytes":2'],['"user_ms":30','"user_ms":30,"unknown":"private"'],
      ["elapsed_ns=1000000000","elapsed_ns=9999999999999999"],
    ].map(([a,b])=>rows.map(row=>row.replace(a,b)))]) {
    assert.deepEqual(measured(wrong,"linux"),{ok:false});
  }
  assert.equal(measured(rows,"win32").ok,false);
});

test("原始碼識別及隔離 Linux 讀數只接受單筆固定格式",()=>{
  const {digest,guest}=require("./auth-evidence.cjs");
  const sha="a".repeat(64), label="measurement-source", tag=label+" "+sha;
  assert.equal(digest([tag],label),sha);
  for(const rows of [[],[tag,tag],[tag.slice(0,-1)],[tag+"x"]])
    assert.equal(digest(rows,label),null);
  const row="measurement-linux x86_64 6.5.0-guest 200000 100000 5368709120 313571 4194304 "+sha;
  assert.equal(guest([row]).binary_sha256,sha);
  for(const rows of [[],[row,row],[row+" private"],[row.replace("200000","400000")],
    [row.replace("4194304","5368709121")],[row.replace("313571","0")]])assert.equal(guest(rows),null);
});

test("受控撥號證據不接受缺漏、重複、不支援的版本或不同的目的地結果",()=>{
  const {destinationEvidence}=require("./auth-evidence.cjs");
  for(const version of ["160016","170012","180007"]){
    const row="postgres.destination version="+version+" tls=2 forbidden=4 unexpected_connections=0";
    assert.equal(destinationEvidence([row],version),row);
    for(const rows of [[],[row,row],[" "+row],[row+" extra"],[row.replace("connections=0","connections=1")],
      [row.replace("tls=2","tls=1")],[row.replace("forbidden=4","forbidden=0")]])
      assert.equal(destinationEvidence(rows,version),null);
    assert.equal(destinationEvidence([row.replace(version,"150000")],"150000"),null);
  }
});

test("實庫就緒轉換必須完整且唯一，模擬輸出不能替代",()=>{
  const {recovery}=require("./auth-evidence.cjs");
  const record="session_http.readiness 200 503 200 outage_probe_ms=150 recovery_probe_ms=702";
  assert.deepEqual(recovery([record]),{statuses:[200,503,200],outageMs:150,recoveryMs:702});
  for(const invalid of [
    [],["探針輪詢至觀察到 HTTP 200 共 210 ms"],[record,record],[record,record+" extra"],
    [record.replace("503","500")],[record.replace("200 503","503 200")],
    [record.replace("150","-1")],[record.replace("150","29298")],
    [record.replace("150","0.5")],[record+" extra"],["noise "+record]
  ])assert.equal(recovery(invalid),null);
});

test("序列與並行樣本都必須落在對應的實際量測窗口內",()=>{
  const {measured}=require("./auth-evidence.cjs");
  const lines=intervals();
  const elapsed=(rows,key,ns)=>rows.map(row=>row.startsWith("resources "+key+" ")?row.replace(/elapsed_ns=\d+/,"elapsed_ns="+ns):row);
  const sum200=100*10000+90*15999+10*20001;
  for(const [key,minimum] of [
    ["timing.false",4*sum200],["timing.true",2*sum200],["validate",sum200],
    ["reload.1024.before",sum200],["reload.4096.after",sum200],
    ["reload.1024.during",4*512000000],["reload.4096.during",4*512000000],
  ]){
    assert.ok(measured(elapsed(lines,key,minimum),"linux").ok,key);
    assert.deepEqual(measured(elapsed(lines,key,minimum-1),"linux"),{ok:false},key);
  }
  const short=lines.map(row=>row.replace("us=512000","us=1"));
  assert.deepEqual(measured(elapsed(short,"reload.1024.during",sum200-1),"linux"),{ok:false});
  const mixed=short.map(row=>row.replace("batch=0 us=1","batch=0 us=512000"));
  const combined=512000000+sum200-50*10000;
  assert.ok(measured(elapsed(mixed,"reload.1024.during",combined),"linux").ok);
  assert.deepEqual(measured(elapsed(mixed,"reload.1024.during",combined-1),"linux"),{ok:false});
  const fromLast=lines.map(row=>/^samples timing\.(absent|cooling) parallel=true /.test(row)?
    row.replace("10000, 10000","20001, 10000").replace("20001, 20001]","20001, 10000]"):row);
  assert.deepEqual(measured(elapsed(fromLast,"timing.true",2*sum200),"linux"),{ok:false});
  assert.ok(measured(elapsed(fromLast,"timing.true",2*sum200+10001),"linux").ok);
  const moveFirstSample=row=>row.replace("10000, 10000","20001, 10000").replace("20001, 20001]","10000, 20001]");
  const move=kind=>row=>row.startsWith("samples timing."+kind+" parallel=true ")?moveFirstSample(row):row;
  const earlier=lines.map(move("absent"));
  assert.deepEqual(measured(elapsed(earlier,"timing.true",2*sum200),"linux"),{ok:false});
  assert.ok(measured(elapsed(earlier,"timing.true",2*sum200+10001),"linux").ok);
  const samePair=earlier.map(move("cooling"));
  const otherPair=earlier.map(move("wrong"));
  assert.ok(measured(elapsed(samePair,"timing.true",2*sum200),"linux").ok);
  assert.deepEqual(measured(elapsed(otherPair,"timing.true",2*sum200),"linux"),{ok:false});
  assert.ok(measured(elapsed(otherPair,"timing.true",2*sum200+20002),"linux").ok);
  assert.deepEqual(measured(elapsed(lines,"reload.4096.during",1000000000),"linux"),{ok:false});
});
