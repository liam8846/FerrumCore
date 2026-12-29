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
      action === "login" && !opt.invalid ? JSON.stringify({ username: opt.control ? "drill.control" : user, password: opt.bad ? "bad" : pass }) : "{}";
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
        try {
          resolve(parseResponse(action, method, raw));
        } catch (error) {
          reject(error);
        }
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

  function parseResponse(action, method, raw) {
    const [st, proto, time] = raw.trim().split("\n").pop().split(" ");
    const [head, resp = ""] = raw.split("\r\n\r\n");
    const cookie = head.match(/^set-cookie: ([^\r\n]+)/im)?.[1];
    const response = { action, method, status: Number(st), proto, ms: Math.round(Number(time) * 1000), head, resp, cookie };
    if (response.status >= 400) problem(response, response.status);
    return response;
  }

  function burst(ip, n, followUp) {
    const login = followUp?.login === true;
    const action = login ? "login" : "me";
    const transfers = [];
    const count = followUp ? n + 1 : n;
    for (let i = 1; i <= count; i++) {
      const final = i > n;
      const options = [
        "silent", "show-error", "max-time = 6", 'noproxy = "*"',
        "cacert = " + JSON.stringify(ca), 'resolve = "localhost:443:127.0.0.1"',
        "interface = 127.0.0." + ip, "url = https://localhost/api/auth/" + action,
        'header = "X-Forwarded-For: 192.0.2.' + i + '"',
      ];
      if (login || final) options.push('header = "Origin: https://localhost"', 'header = "X-CSRF-Protection: 1"',
        'header = "Content-Type: application/json"');
      if (login) {
        const data = final ? { username: user, password: "bad" } : { username: "!", password: "synthetic" };
        options.push("data = " + JSON.stringify(JSON.stringify(data)));
      }
      if (final) {
        options.push('header = "X-Forwarded-Proto: http"');
        if (followUp.key) options.push("header = " + JSON.stringify("Cookie: " + followUp.key));
        options.push('dump-header = "-"', 'write-out = "\\n%{http_code} %{http_version} %{time_total}"');
      } else {
        options.push("output = /dev/null", 'write-out = "%{http_code}\\n"');
      }
      transfers.push(options.join("\n"));
    }
    const raw = docker(["exec", "-i", name, "curl", "--fail-early", "-K", "-"], transfers.join("\nnext\n") + "\n");
    const lines = raw.split("\n");
    const codes = lines.splice(0, n).map(Number);
    verify(codes.length === n && codes.every((c) => [401, 429].includes(c)), "unexpected burst response");
    verify(followUp ? lines[0]?.startsWith("HTTP/") : lines.join("") === "", "unexpected burst output");
    const response = followUp ? parseResponse(action, login ? "POST" : "GET", lines.join("\n")) : undefined;
    return { codes, response };
  }

  function checkProblem(r, data) {
    if (r.action.startsWith("/")) return;
    const op = contract().paths["/api/auth/" + r.action][r.method.toLowerCase()];
    const response = op.responses[r.status];
    verify(response, "missing error contract " + r.status);
    validate(response.content["application/problem+json"].schema, data);
    if (r.status === 429) {
      const retry = response.headers["Retry-After"];
      const headers = r.head.split("\r\n").filter(v => /^retry-after:/i.test(v));
      verify(retry.required && headers.length === 1 && /^retry-after: 1$/i.test(headers[0]), "retry delay");
      validate(retry.schema, Number(headers[0].split(":")[1]));
    }
  }

  function validate(spec, value) {
    if (spec.type === "object") {
      verify(value && typeof value === "object" && !Array.isArray(value), "problem object");
      for (const field of spec.required) verify(Object.hasOwn(value, field), "missing " + field);
      for (const [field, child] of Object.entries(spec.properties))
        if (Object.hasOwn(value, field)) validate(child, value[field]);
    } else if (spec.type === "array") {
      verify(Array.isArray(value) && value.length >= spec.minItems && value.length <= spec.maxItems, "problem array");
      for (const item of value) validate(spec.items, item);
    } else {
      verify(spec.type === "integer" ? Number.isInteger(value) : typeof value === spec.type, "problem type");
      if (spec.minimum !== undefined) verify(value >= spec.minimum, "problem minimum");
      if (spec.enum) verify(spec.enum.includes(value), "problem enum");
      if (spec.maxLength) verify([...value].length <= spec.maxLength, "problem length");
      if (spec.pattern) verify(new RegExp(spec.pattern).test(value), "problem pattern");
      if (spec.format === "uri") verify(URL.canParse(value), "problem URI");
    }
  }

  function problem(r, status) {
    expect(r, status, "outage");
    let data;
    try { data = JSON.parse(r.resp.slice(0, r.resp.lastIndexOf("\n"))); }
    catch { throw new Error("invalid problem JSON"); }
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
