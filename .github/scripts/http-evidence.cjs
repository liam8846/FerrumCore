const fs = require("node:fs");
const assert = require("node:assert/strict");
const path = require("node:path");

function rows(file, header, count) {
  const [first, ...lines] = fs.readFileSync(file, "utf8").trimEnd().split(/\r?\n/);
  assert.equal(first, header);
  assert.equal(lines.length, count);
  return lines.map(line => {
    const fields = line.split(",");
    assert.equal(fields.length, header.split(",").length);
    return fields;
  });
}

function integer(value) {
  assert.match(value, /^\d+$/);
  assert.ok(Number.isSafeInteger(Number(value)));
  return Number(value);
}

function percentile(values, p) {
  assert.ok(values.length);
  return [...values].sort((a, b) => a - b)[Math.ceil(p * values.length / 100) - 1];
}

function distribution(values) {
  return Object.fromEntries([50, 95, 99].map(p => ["p" + p, percentile(values, p)]));
}

function echo(root) {
  const fields = "connection,nonblocking,turn,connect_us,write_us,first_byte_us,roundtrip_us";
  const groups = {};
  rows(path.join(root, "echo.csv"), fields, 32).forEach(([id, mode, turn, ...times], index) => {
    assert.equal(integer(id), Math.floor(index / 2));
    assert.equal(mode, String([1, 2].includes(Number(id) % 4)));
    assert.equal(integer(turn), 1 + index % 2);
    const [connect, write, first, total] = times.map(integer);
    assert.ok(first >= write && total >= first);
    const group = (groups[mode + "-" + turn] ??= { connect: [], write: [], first: [], total: [] });
    for (const [key, value] of Object.entries({ connect, write, first, total })) group[key].push(value);
  });
  for (const group of Object.values(groups)) {
    for (const key of Object.keys(group)) group[key] = percentile(group[key], 50);
  }
  return groups;
}

function position(round,mode,modes) {
  const shifted=[0,1,3,2].map(index=>modes[(index+round-1)%4]);
  if(round>4)shifted.reverse();
  return shifted.indexOf(mode)+1;
}

function checkResources(values,platform) {
  if (!["windows","linux"].includes(platform) && values.cpu_ms===null) return;
  for (const key of ["cpu_ms","user_ms","kernel_ms"]) assert.ok(Number.isFinite(values[key]) && values[key]>=0);
  for (const key of ["peak_rss_bytes","rss_start_bytes","rss_end_bytes","ticks_per_second"])
    assert.ok(Number.isSafeInteger(values[key]) && values[key]>0);
  assert.ok(values.peak_rss_bytes>=Math.max(values.rss_start_bytes,values.rss_end_bytes));
  assert.ok(Math.abs(values.user_ms+values.kernel_ms-values.cpu_ms)<1e-9);
  if(platform==="windows")assert.equal(values.ticks_per_second,10000000);
}

function checkLoad(dir,data,env,requests,scheduled) {
  let cold=0;
  assert.equal(data.load.requests,env.requests);
  assert.equal(data.load.rejections,0);
  assert.ok(Math.abs(data.load.success_per_second - env.requests/data.load.seconds)<1e-8);
  checkResources(data.resources,env.os);
  assert.equal(data.load.success, env.requests);
  assert.equal(data.load.errors, 0);
  assert.equal(data.load.timeouts, 0);
  assert.ok(Number.isFinite(data.load.seconds) && data.load.seconds > 0);
  const header = "index,status,scheduled_us,request_us,timed_out";
  const samples = rows(path.join(dir, "samples.csv"), header, env.requests);
  samples.forEach(([id, status, end, elapsed, timeout], i) => {
    assert.equal(integer(id), i);
    assert.equal(status, "200");
    assert.equal(timeout, "false");
    assert.ok(integer(end) >= integer(elapsed));
    assert.ok(i*1e6/env.requests_per_second+Number(end) <= data.load.seconds*1e6+1);
    if (i < env.workers && Number(elapsed) > 100000) cold++;
    requests.push(Number(elapsed));
    scheduled.push(Number(end));
  });
  for (const [key, values] of [["request_us", requests], ["scheduled_us", scheduled]]) {
    const sample=values.slice(-env.requests);
    assert.equal(data.load[key].p999,percentile(sample,99.9));
    for (const [p, value] of Object.entries(distribution(sample))) {
      assert.equal(data.load[key][p], value);
    }
  }
  return cold;
}

function summarize(root, mode, env) {
  const requests = [], scheduled = [], cpu = [], peaks = [], tails = [];
  const user = [], kernel = [], positions = [];
  let rejected = 0, cold = 0, seconds = 0, failures = 0;
  for (let round = 1; round <= env.rounds; round++) {
    const dir = path.join(root, mode + "-" + round);
    const data = JSON.parse(fs.readFileSync(path.join(dir, "summary.json"), "utf8"));
    assert.equal(data.mode, mode);
    assert.equal(data.round, round);
    assert.equal(data.position,position(round,mode,env.modes));
    positions.push(data.position);
    cold+=checkLoad(dir,data,env,requests,scheduled);
    user.push(data.resources.user_ms);
    kernel.push(data.resources.kernel_ms);
    assert.ok(Number.isSafeInteger(data.burst) && data.burst > 0 && data.burst <= env.burst_requests);
    for(const field of ["startup_us","drain_us"]) assert.ok(Number.isSafeInteger(data[field]) && data[field]>0);
    if (["standard", "diagnostic"].includes(mode)) {
      assert.equal(data.telemetry.dropped, 0);
      assert.ok(Number.isSafeInteger(data.telemetry.metrics_bytes) && data.telemetry.metrics_bytes>0);
      assert.ok(Number.isSafeInteger(data.log_bytes) && data.log_bytes>0);
      assert.equal(data.telemetry.samples, env.requests + env.burst_requests + env.warmup + 2);
    }
    seconds += data.load.seconds;
    failures += data.load.errors;
    rejected += data.burst;
    cpu.push(data.resources.cpu_ms);
    peaks.push(data.resources.peak_rss_bytes);
    tails.push(data.load.request_us.p99);
  }
  return { mode, n: requests.length, cold, rejected, success_per_second:requests.length/seconds, error_rate:failures/(requests.length+failures), request_us: distribution(requests),
    scheduled_us: distribution(scheduled), round_p99_us: tails,
    positions, round_cpu_ms:cpu, round_user_ms:user, round_kernel_ms:kernel,
    median_user_ms:user.every(Number.isFinite)?percentile(user,50):null,
    median_kernel_ms:kernel.every(Number.isFinite)?percentile(kernel,50):null,
    median_cpu_ms: cpu.every(Number.isFinite) ? percentile(cpu, 50) : null,
    peak_bytes: peaks.every(Number.isFinite) ? Math.max(...peaks) : null };
}

function parameters(env,current,soak=false) {
  assert.equal(env.profile, "release");
  assert.match(env.os,/^[a-z][a-z0-9_-]*$/);
  assert.equal(env.format,2);
  assert.deepEqual(env.features,["example","metrics","openapi"]);
  assert.equal(env.db,false);
  assert.equal(env.warmup,20);
  assert.equal(env.windows_per_process,soak?30:1);
  assert.equal(env.endpoint,"POST /api/v1/greet");
  assert.equal(env.sample,"小明");
  assert.equal(env.percentile,"nearest-rank");
  assert.equal(env.per_ip_rate_per_sec,128);
  assert.equal(env.per_ip_burst,256);
  for(const name of ["build_ms","executable_bytes","parallelism"])assert.ok(Number.isSafeInteger(env[name]) && env[name]>0);
  assert.equal(env.requests_per_second,100);
  assert.match(env.toolchain,/^rustc 1[.]100[.]1 /);
  assert.match(env.cargo,/^cargo 1[.]100[.]1 /);
  assert.match(env.binary,/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/);
  assert.match(env.build_overrides,/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/);
  if(current)assert.equal(env.source,require("./linux-sources.cjs").fingerprint());
  if (["linux","windows"].includes(env.os))assert.ok(Number.isSafeInteger(env.memory_bytes)&&env.memory_bytes>0);
  assert.match(env.source, /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/);
  assert.deepEqual(env.modes, soak?["standard"]:["baseline", "minimal", "standard", "diagnostic"]);
  assert.equal(env.rounds,soak?1:8);
  assert.equal(env.requests, 1000);
  assert.equal(env.workers, 4);
  assert.equal(env.burst_requests, 512);
}

function report(root, current) {
  assert.ok(!fs.readdirSync(root).some(name=>name.endsWith(".failure")));
  const env=JSON.parse(fs.readFileSync(path.join(root,"environment.json"),"utf8"));
  parameters(env,current);
  return { source:env.source, binary:env.binary, build_overrides:env.build_overrides, echo_p50_us:echo(root), modes:env.modes.map(m=>summarize(root,m,env)) };
}

function soakReport(root,current) {
  const names=fs.readdirSync(root);
  assert.ok(!names.some(name=>name.endsWith(".failure")));
  const read=dir=>JSON.parse(fs.readFileSync(path.join(dir,"summary.json"),"utf8"));
  const env=JSON.parse(fs.readFileSync(path.join(root,"environment.json"),"utf8"));
  parameters(env,current,true);
  const summary=read(root),count=env.windows_per_process;
  assert.equal(summary.windows,count);
  assert.equal(names.filter(name=>name.startsWith("window-")).length,count);
  assert.ok(Number.isSafeInteger(summary.burst) && summary.burst>0 && summary.burst<=env.burst_requests);
  assert.equal(summary.telemetry.dropped,0);
  assert.equal(summary.telemetry.samples,env.requests*count+env.burst_requests+env.warmup+2);
  assert.ok(Number.isSafeInteger(summary.telemetry.metrics_bytes) && summary.telemetry.metrics_bytes>0);
  const windows=[],requests=[],scheduled=[];
  let cold=0,seconds=0;
  for(let i=1;i<=count;i++){
    const dir=path.join(root,"window-"+String(i).padStart(2,"0"));
    const data=read(dir);
    assert.equal(data.window,i);
    cold+=checkLoad(dir,data,env,requests,scheduled);
    seconds+=data.load.seconds;
    windows.push({index:i,p99:data.load.request_us.p99,resources:data.resources});
  }
  assert.ok(Number.isFinite(summary.seconds) && summary.seconds>=seconds);
  return {source:env.source,binary:env.binary,build_overrides:env.build_overrides,n:requests.length,
    rejected:summary.burst,errors:0,cold,request_us:distribution(requests),scheduled_us:distribution(scheduled),
    load_seconds:seconds,wall_seconds:summary.seconds,success_per_second:requests.length/seconds,windows};
}

if(require.main===module){
  const [root,...flags]=process.argv.slice(2);
  assert.ok(root && new Set(flags).size===flags.length && flags.every(name=>["--current","--soak"].includes(name)));
  const parse=flags.includes("--soak")?soakReport:report;
  console.log(JSON.stringify(parse(root,flags.includes("--current")),null,2));
}
module.exports={position,checkResources,parameters,report,soakReport};
