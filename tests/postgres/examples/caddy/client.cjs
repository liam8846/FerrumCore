const { spawn } = require("node:child_process");

module.exports = function client({ name, ca, user, pass, secrets, verify, docker, contract }) {
  let ordinal = 0;
  function curl(action, key = "", opt = {}) {
    const method = action === "me" || action.startsWith("/") ? "GET" : "POST";
    const headers = [
      "Host: localhost",
      "X-Forwarded-For: 192.0.2." + ((++ordinal % 250) + 1),
      "X-Forwarded-Proto: http",
      "Content-Type: application/json",
    ];
    if (opt.origin !== false) headers.push("Origin: " + (opt.origin || "https://localhost"));
    if (opt.csrf !== false) headers.push("X-CSRF-Protection: 1");
    if (key) headers.push("Cookie: " + key);
    const body =
      action === "login" ? JSON.stringify({ username: user, password: opt.bad ? "bad" : pass }) : "{}";
    const args = [
      "exec",
      "-i",
      name,
      "curl",
      "--noproxy",
      "*",
      "-sS",
      "--max-time",
      "9",
      "--cacert",
      ca,
      "--resolve",
      "localhost:443:127.0.0.1",
      "--interface",
      "127.0.0." + (opt.ip || 1),
      "-D",
      "-",
      "-K",
      "-",
      "-w",
      "\n%{http_code} %{http_version} %{time_total}",
      "https://localhost" + (action.startsWith("/") ? action : "/api/auth/" + action),
    ];
    const input =
      headers.map((v) => "header = " + JSON.stringify(v)).join("\n") +
      "\n" +
      (method === "POST" ? "data = " + JSON.stringify(body) + "\n" : "");
    return new Promise((resolve, reject) => {
      const proc = spawn("docker", args, { windowsHide: true, timeout: 15000 });
      let raw = "";
      proc.stdout.setEncoding("utf8");
      proc.stdout.on("data", (s) => (raw += s));
      proc.stderr.resume();
      proc.on("error", reject);
      proc.stdin.on("error", () => {});
      proc.stdin.end(input);
      proc.on("close", (code) => {
        if (code !== 0) return reject(new Error("TLS curl code=" + code));
        const [st, proto, time] = raw.trim().split("\n").pop().split(" ");
        const [head, resp = ""] = raw.split("\r\n\r\n");
        const cookie = head.match(/^set-cookie: ([^\r\n]+)/im)?.[1];
        resolve({ action, method, status: Number(st), proto, ms: Math.round(Number(time) * 1000), head, resp, cookie });
      });
    });
  }
  function expect(r, n, label) {
    verify(r.status === n, label + " expected " + n + " got " + r.status);
    verify(!/^server:/im.test(r.head), "server header");
    if (n >= 400) verify(!r.cookie, "error overwrote cookie");
    return r;
  }
  function token(r) {
    expect(r, 200, "issue");
    verify(
      /^__Host-session=[\da-f]{64}; Max-Age=\d+; Path=\/; Secure; HttpOnly; SameSite=Strict$/.test(r.cookie),
      "cookie security",
    );
    verify(
      /^cache-control: no-store/im.test(r.head) && /^strict-transport-security:/im.test(r.head),
      "security headers",
    );
    const key = r.cookie.split(";")[0];
    secrets.push(
      key.split("=")[1],
      require("node:crypto").createHash("sha256").update(key.split("=")[1]).digest("hex"),
    );
    verify(!r.resp.includes(key.split("=")[1]), "credential in response");
    return key;
  }
  async function request(action, key, status, options) {
    return expect(await curl(action, key, options), status, action);
  }

  const base = "curl -sS --max-time 6 --cacert " + ca + ' --resolve localhost:443:127.0.0.1 --noproxy "*" ';
  function burst(ip, n, login = false) {
    const action = login ? "login" : "me";
    const args = login
      ? '-H "Origin: https://localhost" -H "X-CSRF-Protection: 1" -H "Content-Type: application/json" -d \'{"username":"!","password":"synthetic"}\''
      : "";
    const cmd =
      "set -eu\nfor i in $(seq 1 " +
      n +
      "); do " +
      base +
      " --interface 127.0.0." +
      ip +
      ' -H "X-Forwarded-For: 192.0.2.$i" ' +
      args +
      ' -o /dev/null -w "%{http_code} " https://localhost/api/auth/' +
      action +
      "; done\n";
    const raw = docker(["exec", "-i", name, "sh", "-s"], cmd);
    const codes = raw.trim().split(/\s+/).map(Number);
    verify(codes.length === n && codes.every((c) => [401, 429].includes(c)), "unexpected burst response");
    return codes;
  }

  function checkProblem(r, data) {
    if (r.action.startsWith("/")) return;
    const op = contract().paths["/api/auth/" + r.action][r.method.toLowerCase()];
    const schema = op.responses[r.status].content["application/problem+json"].schema;
    for (const field of schema.required) {
      const spec = schema.properties[field];
      const value = data[field];
      const valid = spec.type === "integer" ? Number.isInteger(value)
        : spec.type === "array" ? Array.isArray(value) : typeof value === spec.type;
      verify(valid && (!spec.enum || spec.enum.includes(value)), "problem " + field);
      if (spec.pattern) verify(new RegExp(spec.pattern).test(value), "problem pattern " + field);
    }
  }

  function problem(r, status) {
    expect(r, status, "outage");
    const data = JSON.parse(r.resp.slice(0, r.resp.lastIndexOf("\n")));
    checkProblem(r, data);
    verify(
      data.status === status &&
        /^([0-9a-f]{32}|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/.test(data.trace_id) &&
        data.type &&
        data.code &&
        data.title,
      "error schema",
    );
    for (const v of [
      "content-type: application/problem+json",
      "cache-control: no-store",
      "strict-transport-security:",
      "x-frame-options: deny",
      "x-content-type-options: nosniff",
      "referrer-policy: no-referrer",
    ])
      verify(r.head.toLowerCase().includes(v), "missing " + v);
    return data.code;
  }

  return { curl, request, expect, token, burst, problem };
};
