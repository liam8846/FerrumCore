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
    if (milestones.includes(key)) {
      if (key !== milestones[found.length]) invalid = true;
      found.push(line);
    }
  }
  return { ok: !invalid && found.length === milestones.length, found };
}

function benchmark(lines) {
  const expected = new Map();
  for (const parallel of [false, true])
    for (const name of ["absent", "wrong", "disabled", "cooling"])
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
    if (publication && expected.delete(publication[1])) {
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

function main(mode, exit) {
  if (!["e2e", "normal", "single"].includes(mode)) throw new Error("unknown evidence mode");
  const e2e = mode === "e2e";
  const step = e2e ? "auth-e2e" : "auth-benchmark";
  const prefix = "target/auth-" + mode;
  const lines = read(prefix + ".raw");
  const result = (e2e ? lifecycle : benchmark)(lines);
  const status = read(prefix + ".status");
  const summary = {
    exitCode: /^\d{1,3}$/.test(exit) ? Number(exit) : null,
    diagnostics: diagnostics(lines),
    mode, platform: process.platform, arch: process.arch, cpus: os.availableParallelism(),
    revision: metadata("git", ["rev-parse", "HEAD"], /^([a-f0-9]{40})$/),
    rustc: metadata("rustc", ["--version"], /^rustc (\d+\.\d+\.\d+) /),
    commandPassed: exit === "0" && status.length === 1 && status[0] === JSON.stringify({ step, status: "PASS" }),
    ...result,
  };
  summary.ok = Boolean(summary.ok && summary.commandPassed && summary.revision && summary.rustc &&
    (mode !== "single" || summary.cpus === 1));
  const state = summary.ok ? "PASS" : "FAIL";
  fs.writeFileSync(prefix + ".jsonl", JSON.stringify({ step, status: state }) + "\n");
  fs.writeFileSync(e2e ? "target/auth-lifecycle.log" : prefix + ".txt", summary.found.join("\n") + "\n");
  fs.writeFileSync(prefix + ".json", JSON.stringify(summary, null, 2) + "\n");
  console.log(mode, summary.ok ? "PASS" : "FAIL", summary.found.length, "records");
  if (!summary.ok) process.exitCode = 1;
}

if (require.main === module) main(process.argv[2], process.argv[3]);
module.exports = { benchmark, lifecycle, milestones, diagnostics };
