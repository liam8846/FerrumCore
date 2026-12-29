const fs = require("node:fs");
const os = require("node:os");
const { execFileSync } = require("node:child_process");

const drain = "graceful drain locked request 200 elapsed ms";
const scan = "log scan no markers";
const milestones = [
  "PASS delivery isolation http/1.1",
  "PASS delivery isolation h2",
  "PASS Caddy discarded TLS replies login renew logout logout-all, one commit each",
  "PASS 422 validation fields and bounds",
  "PASS renew/logout race invalidated both credentials",
  "PASS login quota 401x5 429x3, authenticated route 200",
  "PASS edge other source and recovery 200, login isolated from normal API",
  "PASS reload server.invalid_route",
  "PASS reload applied",
  "PASS reload config.invalid_value",
  "PASS reload server.restart_required",
  "PASS reload applied",
  "PASS valid hot reload, invalid quota and auth disable rejected, restored 16/32, no revival",
  "PASS permission loss 503 Problem JSON, permission restored 200",
  "PASS restored DB + restart retains active and revoked state",
  drain,
  "PASS isolation, disabled route 404, compatible restore, graceful drain exit=0",
  scan,
];

function lifecycle(lines) {
  const found = [];
  let invalid = false;
  for (const line of lines) {
    if (/^(FAIL|log scan FAIL)/.test(line)) invalid = true;
    let key = line;
    if (/^graceful drain locked request 200 elapsed ms \d{1,6}$/.test(line)) key = drain;
    else if (/^log scan no markers events \d{1,8} edge \d{1,8}$/.test(line)) key = scan;
    else if (line === drain || line === scan) invalid = true;
    if (/^(?:PASS reload|graceful drain locked request|log scan)(?:\s|$)/.test(line) && !milestones.includes(key))
      invalid = true;
    if (milestones.includes(key)) {
      if (key !== milestones[found.length]) invalid = true;
      found.push(line);
    }
  }
  return { ok: !invalid && found.length === milestones.length, found };
}

const loginCases=["absent", "wrong", "disabled", "cooling"];

function benchmark(lines) {
  const expected = new Map();
  for (const parallel of [false, true])
    for (const name of loginCases)
      expected.set("timing." + name + " parallel=" + parallel, 200);
  for (const name of ["baseline", "same_account_hold_50ms"]) expected.set("validate." + name, 100);
  for (const target of [1024, 4096]) {
    for (const phase of ["before", "during", "after"])
      expected.set("reload." + phase + " target=" + target, 200);
    for (let batch = 0; batch < 4; batch++) expected.set("publication target=" + target + " batch=" + batch, 1);
  }
  const found = [];
  let invalid = false;
  for (const line of lines) {
    if (!/^(timing\.|validate\.|reload\.|publication )/.test(line)) continue;
    const publication = /^(publication target=\d+ batch=\d+) us=([1-9]\d{0,11})$/.exec(line);
    if (publication && +publication[2] <= 5000000 && expected.delete(publication[1])) {
      found.push(line);
      continue;
    }
    const sample = /^(.+?) n=(\d+) us p50=(\d+) p95=(\d+) p99=(\d+)$/.exec(line);
    if (!sample) { invalid = true; continue; }
    const [, label, n, p50, p95, p99] = sample;
    const load = /^(reload\.\w+ target=(\d+)) sources=(\d+)$/.exec(label);
    const key = load ? load[1] : label;
    if ((key.startsWith("reload.") && (!load || +load[3] < +load[2] || +load[3] > 16384)) ||
        key.startsWith("publication ") || expected.get(key) !== +n ||
        !(+p50 > 0 && +p50 <= +p95 && +p95 <= +p99 && Number.isSafeInteger(+p99))) {
      invalid = true;
      continue;
    }
    expected.delete(key);
    found.push(line);
  }
  return { ok: !invalid && expected.size === 0, found, missing: [...expected.keys()] };
}

function sumNs(values) {
  return values.reduce((total,ns)=>total+BigInt(ns),0n);
}

function pairedLoginNs(samples) {
  const times=loginCases.map(name=>samples["timing."+name+" parallel=true"]);
  let elapsed=0n;
  for(let round=0;round<times[0].length;round++){
    const rotated=offset=>times[(round+1+offset)%times.length][round];
    elapsed+=BigInt(Math.max(rotated(0),rotated(1)))+BigInt(Math.max(rotated(2),rotated(3)));
  }
  return elapsed;
}

function consistentWindows(samples,resources,found) {
  const fits=(name,ns)=>ns<=BigInt(resources[name].elapsed_ns);
  const serial=loginCases.flatMap(name=>samples["timing."+name+" parallel=false"]);
  if(!fits("timing.false",sumNs(serial)) || !fits("timing.true",pairedLoginNs(samples)))return false;
  if(!fits("validate",sumNs(samples["validate.baseline"])+sumNs(samples["validate.same_account_hold_50ms"])))return false;
  const publish=new Map();
  for(const line of found){
    const match=/^publication target=(\d+) batch=(\d+) us=(\d+)$/.exec(line);
    if(match)publish.set(match[1]+"."+match[2],BigInt(match[3])*1000n);
  }
  for(const [label,ns] of Object.entries(samples)){
    const reload=/^reload\.(before|during|after) target=(\d+) /.exec(label);
    if(!reload)continue;
    const [,phase,target]=reload;
    let elapsed=0n;
    for(let batch=0;batch<4;batch++){
      const requests=sumNs(ns.slice(50*batch,50*(batch+1)));
      const publication=phase==="during"?publish.get(target+"."+batch):0n;
      if(publication===undefined)return false;
      elapsed+=requests>publication?requests:publication;
    }
    if(!fits("reload."+target+"."+phase,elapsed))return false;
  }
  return true;
}

function measured(lines, platform) {
  const summary = benchmark(lines);
  if (!summary.ok || !["win32","linux"].includes(platform)) return {ok:false};
  const expected = new Map(summary.found.filter(s=>!s.startsWith("publication ")).map(row=>[row.split(" n=")[0],row]));
  const intervals = new Map([["timing.false",800],["timing.true",800],["validate",200]]);
  for (const target of [1024,4096]) for (const phase of ["before","during","after"])
    intervals.set("reload."+target+"."+phase,200);
  const samples = {}, resources = {};
  for (const line of lines) {
    if (line.startsWith("samples ")) {
      const match = /^samples (.+) ns=\[([1-9]\d{0,15}(?:, [1-9]\d{0,15}){99,199})\]$/.exec(line);
      if (!match || !expected.has(match[1])) return {ok:false};
      const label=match[1], ns=match[2].split(", ").map(Number);
      if (!ns.every(Number.isSafeInteger)) return {ok:false};
      const sorted=ns.toSorted((a,b)=>a-b);
      const percentiles=[50,95,99].map(p=>"p"+p+"="+Math.floor(sorted[Math.ceil(ns.length*p/100)-1]/1000));
      if (expected.get(label)!==label+" n="+ns.length+" us "+percentiles.join(" ")) return {ok:false};
      expected.delete(label);
      samples[label]=ns;
    }
    if (line.startsWith("resources ")) {
      const match=/^resources ([a-z0-9.]+) n=([1-9]\d{0,2}) elapsed_ns=([1-9]\d{0,15}) (\{.{1,512}\})$/.exec(line);
      if (!match || intervals.get(match[1])!==Number(match[2]) || !Number.isSafeInteger(+match[3])) return {ok:false};
      const [name,n,ns]=[match[1],+match[2],+match[3]];
      let usage;
      try {
        usage=JSON.parse(match[4]);
        const keys=["cpu_ms","kernel_ms","peak_rss_bytes","rss_end_bytes","rss_start_bytes","ticks_per_second","user_ms"];
        if (Object.keys(usage).sort().join()!==keys.join()) return {ok:false};
        if (keys.some(key=>!Number.isFinite(usage[key]) || usage[key]>Number.MAX_SAFE_INTEGER)) return {ok:false};
        require("./http-evidence.cjs").checkResources(usage,platform==="win32"?"windows":"linux");
      } catch { return {ok:false}; }
      resources[name]={n,elapsed_ns:ns,rps:n*1e9/ns,...usage};
      intervals.delete(name);
    }
  }
  if (intervals.size || expected.size || !consistentWindows(samples,resources,summary.found)) return {ok:false};
  return {ok:true,samples_ns:samples,resources};
}

function digest(lines,label) {
  const rows=lines.filter(line=>line.startsWith(label+" "));
  if (rows.length!==1) return null;
  const digest=rows[0].slice(label.length+1);
  return /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(digest)?digest:null;
}

function guest(lines) {
  const rows=lines.filter(line=>line.startsWith("measurement-linux "));
  if (rows.length!==1) return null;
  const parts=/^measurement-linux (x86_64|aarch64) ([\w.+-]{1,128}) 200000 100000 5368709120 ([1-9]\d{0,14}) ([1-9]\d{0,14}) ([a-f0-9]{64})$/.exec(rows[0]);
  if (!parts || +parts[4]>5368709120) return null;
  return {arch:parts[1],kernel:parts[2],cpu:2,period_us:100000,memory_bytes:5368709120,
    usage_us:+parts[3],peak_bytes:+parts[4],binary_sha256:parts[5]};
}

function diagnostics(lines) {
  const kinds = {
    compilation: /^error(\[E\d+\])?: (could not compile|failed to run custom build command)/,
    assertion: /panicked at|^test result: FAILED/,
    delivery: /^FAIL (relay TLS|HTTP\/2 settings|delivery exit=)/,
    lifecycle: /^FAIL /,
    hygiene: /^log scan FAIL/,
    timeout: /timed out|Elapsed\(\)|演練逾時/,
  };
  return Object.keys(kinds).filter(name => lines.some(line => kinds[name].test(line)));
}

function read(path) {
  return fs.existsSync(path) ? fs.readFileSync(path, "utf8").split(/\r?\n/).filter(Boolean) : [];
}

function metadata(program, args, pattern) {
  try {
    return execFileSync(program, args, { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim().match(pattern)?.[1];
  } catch {
    return undefined;
  }
}

function destinationEvidence(lines,version) {
  if (!["160016","170012","180007"].includes(version)) return null;
  const events=lines.filter(line=>line.includes("postgres.destination"));
  const proof="postgres.destination version="+version+" tls=2 forbidden=4 unexpected_connections=0";
  return events.length===1 && events[0]===proof ? proof : null;
}

function schemaEvidence(lines) {
  const events=lines.filter(line=>line.includes("schema.queries"));
  if(events.length!==1)return null;
  const record=/^schema\.queries checked=([1-9]\d*) generated=([1-9]\d*) identical=true$/.exec(events[0]);
  if(!record || record[1]!==record[2] || !Number.isSafeInteger(Number(record[1])))return null;
  return Number(record[1]);
}

function mutationLimits(lines) {
  const events=lines.filter(line=>line.startsWith("session_http.mutations"));
  if(events.length!==1 || events[0]!=="session_http.mutations sources_added=2 per_ip=0 global=0 login_denied=1")return null;
  return events[0];
}

function recovery(lines) {
  const entries=lines.filter(line=>line.includes("session_http.readiness"));
  if(entries.length!==1)return null;
  const match=/^session_http\.readiness (200) (503) (200) outage_probe_ms=(0|[1-9]\d{0,4}) recovery_probe_ms=(0|[1-9]\d{0,4})$/.exec(entries[0]);
  if(!match)return null;
  const [first,denied,restored,outageMs,recoveryMs]=match.slice(1).map(Number);
  if(outageMs+recoveryMs>=30000)return null;
  return {statuses:[first,denied,restored],outageMs,recoveryMs};
}

function main(mode, exit, directory = "target") {
  if (!["e2e", "normal", "single", "linux"].includes(mode)) throw new Error("unknown evidence mode");
  const e2e = mode === "e2e";
  const step = e2e ? "auth-e2e" : mode === "linux" ? "auth-linux" : "auth-benchmark";
  const prefix = directory + "/auth-" + mode;
  const lines = read(prefix + ".raw");
  const result = (e2e ? lifecycle : benchmark)(lines);
  const status = read(prefix + ".status");
  const summary = {
    source: digest(lines,"measurement-source"),
    overrides: digest(lines,"measurement-overrides"),
    host:{release:os.release(),cpu:os.cpus()[0]?.model,memory_bytes:os.totalmem()},
    guest:mode==="linux"?guest(lines):null,
    exitCode: /^\d{1,3}$/.test(exit) ? Number(exit) : null,
    diagnostics: diagnostics(lines),
    mode, platform: process.platform, arch: process.arch, cpus: os.availableParallelism(),
    revision: metadata("git", ["rev-parse", "HEAD"], /^([a-f0-9]{40})$/),
    rustc: metadata("rustc", ["--version"], /^rustc (\d+\.\d+\.\d+) /),
    commandPassed: exit === "0" && status.length === 1 && status[0] === JSON.stringify({ step, status: "PASS" }),
    ...result,
  };
  if(!e2e) {
    const computed=measured(lines,mode==="linux"?"linux":process.platform);
    if(mode!=="linux" && summary.commandPassed) {
      const path="target/session-measurement/release/ferrumcore-server"+(process.platform==="win32"?".exe":"");
      if (fs.existsSync(path)) summary.binary_sha256=require("node:crypto").createHash("sha256").update(fs.readFileSync(path)).digest("hex");
    }
    summary.readiness=recovery(lines);
    summary.mutations=mutationLimits(lines);
    summary.queries=schemaEvidence(lines);
    summary.destination=destinationEvidence(lines,"180007");
    const verified=summary.destination && summary.readiness && summary.mutations && summary.queries && lines.filter(line=>/^test result: ok\. 1 passed; 0 failed; 0 ignored;/.test(line)).length===1
      && summary.source===require("./linux-sources.cjs").fingerprint() && summary.overrides
      && (mode==="linux"?summary.guest:summary.binary_sha256);
    if (computed.ok) {
      summary.samples_ns=computed.samples_ns;
      summary.resources=computed.resources;
    }
    summary.ok=Boolean(summary.ok && computed.ok && verified);
  }
  summary.ok = Boolean(summary.ok && !summary.diagnostics.length && summary.commandPassed && summary.revision && summary.rustc==="1.100.1" &&
    (mode !== "single" || summary.cpus === 1));
  const state = summary.ok ? "PASS" : "FAIL";
  fs.writeFileSync(prefix + ".jsonl", JSON.stringify({ step, status: state }) + "\n");
  fs.writeFileSync(e2e ? directory + "/auth-lifecycle.log" : prefix + ".txt", summary.found.join("\n") + "\n");
  fs.writeFileSync(prefix + ".json", JSON.stringify(summary, null, 2) + "\n");
  console.log(mode, summary.ok ? "PASS" : "FAIL", summary.found.length, "records");
  if (!summary.ok) process.exitCode = 1;
}

if (require.main === module) main(process.argv[2], process.argv[3]);
module.exports = { benchmark, lifecycle, milestones, diagnostics, measured, digest, guest, recovery, mutationLimits, schemaEvidence, destinationEvidence, main };
