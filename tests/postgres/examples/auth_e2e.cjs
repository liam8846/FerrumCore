const fs = require("node:fs"),
  path = require("node:path"),
  net = require("node:net");
const { spawn, spawnSync } = require("node:child_process");
const work = process.env.DRILL_WORK,
  image = process.env.FERRUM_E2E_IMAGE,
  name = "ferrum-e2e-" + require("node:crypto").randomUUID();
const windows = process.platform === "win32";
const network = name + "-bridge";
let isolated = false,
  bind = "127.0.0.1",
  trusted = "127.0.0.1/32",
  upstream = "host.docker.internal";
function prepareNetwork() {
  if (process.platform !== "linux") return;
  docker(["network", "create", "--internal", network]);
  isolated = true;
  const [{ Gateway, Subnet }] = JSON.parse(
    docker(["network", "inspect", "-f", "{{json .IPAM.Config}}", network]),
  );
  verify(net.isIPv4(Gateway) && net.isIPv4(Subnet.split("/")[0]), "invalid private bridge");
  bind = upstream = Gateway;
  trusted = Subnet;
}
const file = (p) => path.join(work, p),
  pause = (ms) => new Promise((r) => setTimeout(r, ms));
const verify = (cond, reason) => {
  if (!cond) throw new Error(reason);
};
let child,
  port,
  logs = "",
  edge = "",
  active = false;
const user = "drill.user",
  pass = fs.readFileSync(0, "utf8"),
  secrets = [user, "drill.control", pass, "__Host-session=", "$argon2id$"];
const env = { FERRUM_POSTGRES: "required", PGHOST: "127.0.0.1" };
if (windows) env.SystemRoot = process.env.SystemRoot;
for (const k of ["PORT", "NAME", "SERVICE_PASSWORD_FILE", "CA_FILE"])
  env["FERRUM_DB_" + k] = process.env["FERRUM_DB_" + k];
const suffix = windows ? ".exe" : "";
const target = path.resolve(process.env.FERRUM_E2E_TARGET, "debug");
const binary = path.join(target, "ferrumcore-server" + suffix);
const standard = path.join(target, "ferrumcore-standard" + suffix);
const config = (burst = 32, enabled = true) => `version=1
[runtime]
request_timeout='5s'
drain_timeout='8s'
[http]
bind='${bind}'
cookies_enabled=true
trusted_proxies=['${trusted}']
allowed_origins=['https://ui.example.test']
allow_credentials=true
per_ip_rate_per_sec=${Math.min(16, burst)}
per_ip_burst=${burst}
[modules.auth]
enabled=${enabled}
concurrency=2
blocked_sha256=['${"1".repeat(64)}']
`;
const { publish, acknowledged } = require("./caddy/publication.cjs");
const set = (value) => publish(file("config"), value, () => pg("publish"));
function docker(args, input) {
  const r = spawnSync("docker", args, { input, encoding: "utf8", timeout: 20000, windowsHide: true });
  verify(r.status === 0, "docker " + args[0] + " failed code=" + r.status);
  return args[0] === "logs" ? r.stdout + r.stderr : r.stdout;
}
let prior = "";
const refresh = () => {
  if (fs.existsSync(file("events.log"))) logs = prior + fs.readFileSync(file("events.log"), "utf8");
};
async function until(check, ms, why) {
  const end = performance.now() + ms;
  for (;;) {
    verify(performance.now() < end, why);
    refresh();
    const done = await check();
    verify(performance.now() < end, why);
    if (done) return;
    await pause(80);
  }
}
async function server(exe = binary) {
  refresh();
  prior = logs;
  const start = logs.length;
  const fd = fs.openSync(file("events.log"), "w");
  child = spawn(exe, ["--port", String(port)], {
    cwd: work,
    env,
    windowsHide: true,
    stdio: [windows && exe === standard ? "pipe" : "ignore", "ignore", fd],
  });
  fs.closeSync(fd);
  child.on("error", () => {
    process.exitCode = 1;
  });
  child.on("exit", (code, signal) => console.log("status", code, signal));
  await until(
    () =>
      new Promise((ok) => {
        if (child.exitCode !== null) {
          const reason = [
            "server.dependency",
            "server.invalid_route",
            "server.io",
            "server.argument",
            "server.state",
          ].find((code) => logs.slice(start).includes(code));
          throw new Error("server exited before listen: " + (reason || "unknown"));
        }
        let socket = net.connect(port, bind, () => {
          socket.end();
          ok(true);
        });
        socket.on("error", () => ok(false));
      }),
    45000,
    "TCP startup",
  );
  console.log("TCP listening");
  await until(
    () => {
      verify(child.exitCode === null, "server boot failed");
      return logs.slice(start).includes("server.ready");
    },
    12000,
    "server startup",
  );
  console.log("PASS backend ready", exe === binary ? "workspace" : "exported standard");
}
function startProxy() {
  docker([
    "run",
    "--rm",
    "-d",
    "--name",
    name,
    ...(isolated ? ["--network", network] : []),
    "-e",
    "FERRUM_UPSTREAM=" + upstream + ":" + port,
    "--tmpfs",
    "/data",
    "--tmpfs",
    "/config",
    image,
  ]);
  active = true;
}
function stopProxy() {
  if (active) {
    try {
      edge += docker(["logs", name]);
    } finally {
      docker(["stop", "-t", "4", name]);
      active = false;
    }
  }
}
const ca = "/data/caddy/pki/authorities/local/root.crt";
const { curl, request, expect, token, burst, problem } = require("./caddy/client.cjs")({
  name,
  ca,
  user,
  pass,
  secrets,
  verify,
  docker,
  contract: () => contract,
});
let contract;
async function ready() {
  await until(
    () => {
      const r = spawnSync("docker", ["exec", name, "test", "-f", ca], { windowsHide: true, timeout: 5000 });
      return r.status === 0;
    },
    8000,
    "internal CA not ready",
  );
}
async function pg(op) {
  fs.writeFileSync(file(op), "1", { flag: "wx", mode: 0o600 });
  await until(() => !fs.existsSync(file(op)), 4500, "isolation step " + op);
}
async function main() {
  verify(/^sha256:[a-f0-9]{64}$/.test(image) && pass?.length === 48, "missing test fixture");
  prepareNetwork();
  fs.mkdirSync(file("config"));
  fs.writeFileSync(file("config/default.toml"), config(), { flag: "wx", mode: 0o600 });
  const exported = spawnSync(binary, ["--openapi"], {
    cwd: work, env: windows ? { SystemRoot: env.SystemRoot } : {}, encoding: "utf8",
    windowsHide: true, timeout: 15000,
  });
  verify(exported.status === 0, "OpenAPI export");
  contract = JSON.parse(exported.stdout);
  console.log("PASS exported auth error schemas");
  const listener = net.createServer();
  await new Promise((r) => listener.listen(0, bind, r));
  port = listener.address().port;
  await new Promise((r) => listener.close(r));
  const m = net.createServer();
  await new Promise((r) => m.listen(0, "127.0.0.1", r));
  env.FERRUM_METRICS = "http";
  env.FERRUM_METRICS_BIND = "127.0.0.1:" + m.address().port;
  await new Promise((r) => m.close(r));
  await server();
  startProxy();
  await ready();
  verify(problem(await curl("/health/ready"), 404) === "http.not_found", "health masking");
  await request("/metrics", "", 404);
  const initial = await curl("me");
  console.log("HTTPS protocol", initial.proto, "me status", initial.status);
  verify(initial.proto === "2", "HTTP/2 negotiation");
  expect(initial, 401, "initial");
  await require("./caddy/delivery.cjs")({
    name, ca: docker(["exec", name, "cat", ca]), user, pass, pg, verify, token, curl, request,
  });
  await pause(2200);
  await exercise();
}
async function exercise() {
  const invalid = await request("login", "", 422, { invalid: true, ip: 29 });
  const data = JSON.parse(invalid.resp.slice(0, invalid.resp.lastIndexOf("\n")));
  const field = data.errors[0];
  for (const errors of [[], Array(17).fill(field), [null], [{ ...field, path: "x".repeat(129) }], [{ ...field, code: "unknown" }]]) {
    const resp = JSON.stringify({ ...data, errors }) + "\n";
    require("node:assert/strict").throws(() => problem({ ...invalid, resp }, 422), /problem/);
  }
  console.log("PASS 422 validation fields and bounds");
  for (const p of ["/health/live", "/health/startup", "/unknown"]) await request(p, "", 404);
  for (const options of [{ csrf: false }, { origin: false }, { origin: "https://evil.invalid" }])
    await request("login", "", 403, options);
  verify(
    problem(await curl("login", "", { bad: true }), 401) === "http.unauthorized",
    "backend error passthrough",
  );
  await request("logout-all", "", 401);
  const first = await curl("login"),
    a = token(first);
  const me = await request("me", a, 200, { origin: "https://ui.example.test" });
  verify(me.resp.includes("report.read") && !me.resp.includes(user), "identity");
  verify(/access-control-allow-credentials: true/i.test(me.head), "cors");
  console.log(
    "PASS probes 404, CSRF + foreign origin 403, wrong credentials 401, CORS, cookie flags, scope, login ms",
    first.ms,
  );
  const rr = await Promise.all([curl("renew", a), curl("renew", a)]);
  rr.sort((a, b) => a.status - b.status);
  const b = token(rr[0]);
  expect(rr[1], 401, "race");
  verify(a !== b, "rotation reuse");
  await request("me", a, 401);
  await request("me", b, 200);
  await request("logout", b, 403, { csrf: false });
  const out = await request("logout", b, 200);
  verify(out.cookie?.includes("Max-Age=0"), "logout cookie");
  await request("me", b, 401);
  await request("logout", "", 200);
  const one = token(await curl("login")),
    two = token(await curl("login"));
  await request("logout-all", one, 200);
  await request("me", two, 401);
  await request("me", one, 401);
  console.log("PASS concurrent renew 200+401 old=401, logout 200 cleared, logout-all 2 revoked");
  const live = token(await curl("login"));
  await race(live);
  await throttle(live);
  await reload(live, b);
  await checkStats(
    "auth_login_per_ip_total",
    "http_rate_limit_per_ip_total",
    "auth_cleanup_runs_total",
    "auth_cleanup_last_success_timestamp_seconds",
  );
  const alt = token(await curl("login", "", { ip: 24 })),
    fresh = token(await curl("renew", alt, { ip: 24 }));
  await request("logout", alt, 200, { ip: 24 });
  await request("me", fresh, 401, { ip: 24 });
  await request("me", live, 200);
  console.log("PASS retired logout revokes rotated session only");
  await pg("deny");
  const denial = await request("me", live, 503);
  verify(denial.resp.includes("trace_id"), "503 problem");
  await pg("allow");
  await request("me", live, 200);
  console.log("PASS permission loss 503 Problem JSON, permission restored 200");
  await failure(live, b);
  await rollback(live, b);
}

async function race(live) {
  const options = { ip: 25 };
  const original = token(await curl("login", "", options));
  const [renew, logout] = await Promise.all([
    curl("renew", original, options),
    curl("logout", original, options),
  ]);
  expect(logout, 200, "concurrent logout");
  verify(logout.cookie?.includes("Max-Age=0"), "logout must clear cookie");
  await request("me", original, 401, options);
  if (renew.status === 200) await request("me", token(renew), 401, options);
  else expect(renew, 401, "rotation lost to logout");
  await request("me", live, 200);
  console.log("PASS renew/logout race invalidated both credentials");
}

async function throttle(live) {
  const { codes: login, response: limit } = burst(4, 7, { login: true });
  console.log("login forged XFF", login.join(","));
  verify(login.join(",") === "401,401,401,401,401,429,429", "login quota");
  console.log(
    "login follow-up",
    limit.status,
    "retry-after",
    /retry-after:/i.test(limit.head),
    "trace",
    limit.resp.includes("trace_id"),
  );
  verify(problem(limit, 429) === "http.rate_limited" && /retry-after: 1/i.test(limit.head), "login 429");
  await request("me", live, 200, { ip: 4 });
  console.log("PASS login quota 401x5 429x3, authenticated route 200");
  const { codes: series, response: limited } = burst(5, 36, { key: live });
  console.log(
    "edge A 401 count",
    series.filter((c) => c === 401).length,
    "429 count",
    series.filter((c) => c === 429).length,
  );
  verify(
    series.slice(0, 32).every((c) => c === 401) && series.slice(32).every((c) => c === 429),
    "edge quota",
  );
  console.log(
    "edge follow-up",
    limited.status,
    "retry-after",
    /retry-after:/i.test(limited.head),
    "trace",
    limited.resp.includes("trace_id"),
  );
  verify(problem(limited, 429) === "http.rate_limited" && /retry-after: 1/i.test(limited.head), "edge 429");
  await request("me", live, 200, { ip: 6 });
  await pause(1100);
  await request("me", live, 200, { ip: 5 });
  console.log("PASS edge other source and recovery 200, login isolated from normal API");
}
async function swap(value, rejection) {
  refresh();
  const pos = logs.lastIndexOf("\n") + 1;
  const end = performance.now() + 5600;
  await set(value);
  await until(() => acknowledged(logs.slice(pos), rejection), end - performance.now(), "reload " + (rejection ?? "applied"));
  console.log("PASS reload", rejection ?? "applied");
}
async function checkStats(...names) {
  const r = await fetch("http://" + env.FERRUM_METRICS_BIND + "/metrics", {
    signal: AbortSignal.timeout(3000),
  });
  const raw = await r.text();
  verify(
    r.status === 200 && !secrets.some((k) => raw.includes(k)) && !raw.includes("127.0.0."),
    "scrape hygiene",
  );
  for (const n of names)
    verify(
      raw.split("\n").some((l) => l.startsWith("ferrum_" + n + " ") && Number(l.split(" ")[1]) > 0),
      "bad metric " + n,
    );
  console.log("PASS internal scrape", names.join(","));
}
async function reload(live, stale) {
  await swap(config().replace("[http]", "[http]\nmax_response_bytes=1024"), "server.invalid_route");
  await request("me", live, 200);
  console.log("PASS insufficient /me budget rejected");
  await swap(config(2));
  const series = burst(7, 6).codes;
  console.log("application 2/s burst=2", series.join(","));
  verify(series.join(",") === "401,401,429,429,429,429", "app quota");
  await request("me", live, 200, { ip: 8 });
  await swap(config(2).replace("per_ip_burst=2", "per_ip_burst=0"), "config.invalid_value");
  await request("me", live, 200, { ip: 9 });
  verify(burst(10, 3).codes.join(",") === "401,401,429", "failed swap changed policy");
  await swap(config(2, false), "server.restart_required");
  await request("me", live, 200, { ip: 11 });
  await swap(config());
  await request("me", stale, 401);
  await request("me", live, 200);
  console.log("PASS valid hot reload, invalid quota and auth disable rejected, restored 16/32, no revival");
}
async function failure(live, stale) {
  const pid = child.pid;
  await pg("outage");
  const immediate = await curl("me", live);
  console.log("DB outage immediate", immediate.status, problem(immediate, 503));
  await pause(4200);
  const later = await curl("me", live);
  console.log("DB outage after cleanup interval", later.status, problem(later, 503));
  await pause(11000);
  await checkStats("auth_cleanup_deferred_total");
  const health = await curl("me", live);
  console.log("DB outage after health interval", health.status, problem(health, 503));
  verify(child.exitCode === null && child.pid === pid, "server stopped");
  await pg("recover");
  const start = Date.now();
  await until(
    async () => {
      const r = await curl("me", live);
      if (r.status === 200) return true;
      problem(r, 503);
      await pause(600);
      return false;
    },
    26000,
    "automatic restoration",
  );
  await request("me", stale, 401);
  verify(child.exitCode === null && child.pid === pid, "server replaced");
  console.log("PASS same PID, same Caddy auto recovery ms", Date.now() - start, "valid 200 revoked 401");
  child.kill("SIGKILL");
  await until(() => child.exitCode !== null || child.signalCode, 5000, "stop");
  const down = await curl("me", live);
  verify(problem(down, 502) === "http.upstream_failed", "proxy 502");
  await pause(11000);
  verify(problem(await curl("me", live), 503) === "http.upstream_failed", "proxy 503");
  console.log("PASS forced upstream stop 502 + unhealthy 503 RFC9457 security headers, no Server or Cookie");
  stopProxy();
  await server();
  startProxy();
  await ready();
  await request("me", live, 200);
  await request("me", stale, 401);
  console.log("PASS restored DB + restart retains active and revoked state");
}
async function drain() {
  refresh();
  let pos = logs.length;
  if (windows) {
    const input = child.stdin;
    verify(input?.writable, "missing drain input");
    await new Promise((resolve, reject) => {
      input.once("error", reject);
      input.end("D", (error) => error ? reject(error) : resolve());
    });
  } else child.kill("SIGTERM");
  await until(() => logs.slice(pos).includes("server.draining"), 2500, "draining");
}
async function stopped() {
  await until(() => child.exitCode !== null, 9500, "drain complete");
  verify(child.exitCode === 0 && logs.includes("server.stopped"), "unclean shutdown");
}
async function rollback(live, stale) {
  stopProxy();
  child.kill("SIGKILL");
  await until(() => child.exitCode !== null || child.signalCode, 5000, "isolate");
  await set(config(32, false));
  await server(standard);
  const internal = await new Promise((resolve, reject) =>
    require("node:http")
      .get({ host: bind, port, path: "/api/auth/me", headers: { Host: "localhost" }, timeout: 3500 }, (r) => {
        r.resume();
        resolve({ status: r.statusCode });
      })
      .on("error", reject),
  );
  console.log("isolated disabled endpoint", internal.status);
  verify(internal.status === 404, "disabled protected route");
  await drain();
  await stopped();
  await set(config());
  await server(standard);
  startProxy();
  await ready();
  await request("me", live, 200);
  await request("me", stale, 401);
  await request("renew", live, 403, { csrf: false });
  await request("logout-all", live, 403, { origin: "https://evil.invalid" });
  await request("me", live, 200);
  await checkStats("http_rate_limit_sources");
  console.log("PASS rejected CSRF renew & cross-origin logout-all leave session active");
  await pg("hold");
  const inflight = curl("me", live);
  await pg("waiting");
  const t = Date.now();
  await drain();
  await pause(150);
  await pg("release");
  const result = await inflight;
  console.log("graceful drain locked request", result.status, "elapsed ms", Date.now() - t);
  expect(result, 200, "inflight");
  await stopped();
  console.log("PASS isolation, disabled route 404, compatible restore, graceful drain exit=0");
}
function teardown() {
  if (child && child.exitCode === null && !child.signalCode) child.kill("SIGKILL");
  try {
    stopProxy();
  } finally {
    if (isolated) {
      docker(["network", "rm", network]);
      isolated = false;
    }
  }
}
const watchdog = setInterval(() => {
  if (fs.existsSync(file("abort")) || !fs.existsSync(work)) {
    teardown();
    process.exit(1);
  }
}, 250);
process.once("SIGTERM", () => {
  teardown();
  process.exit(1);
});
main()
  .catch((e) => {
    const detail = e.message;
    console.log(
      "FAIL",
      secrets.some((s) => detail.includes(s)) ? "sensitive test failure" : detail.slice(0, 110),
    );
    process.exitCode = 1;
  })
  .finally(() => {
    clearInterval(watchdog);
    try {
      teardown();
    } finally {
      refresh();
      if (secrets.some((s) => logs.includes(s) || edge.includes(s))) process.exitCode = 1;
      console.log(
        "log scan",
        secrets.some((s) => logs.includes(s) || edge.includes(s)) ? "FAIL" : "no markers",
        "events",
        logs.trim().split("\n").length,
        "edge",
        edge.trim().split("\n").length,
      );
    }
  });
