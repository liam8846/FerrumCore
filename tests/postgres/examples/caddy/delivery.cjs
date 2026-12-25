const tls = require("node:tls");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const { Duplex, Transform } = require("node:stream");

async function loseReply(name, ca, protocol, { action, cookie, body, message }, verify) {
  const relay = spawn("docker", ["exec", "-i", name, "busybox", "nc", "127.0.0.1", "443"], {
    windowsHide: true, timeout: 10000, stdio: ["pipe", "pipe", "ignore"],
  });
  let drop = false, discarded = 0, delivered = 0;
  const inbound = new Transform({
    transform(chunk, encoding, done) {
      if (drop) {
        discarded += chunk.length;
        if (discarded > 128 && !relay.stdin.writableEnded) relay.stdin.end();
      } else this.push(chunk);
      done();
    },
  });
  relay.stdin.on("error", () => {});
  const wire = Duplex.from({ readable: relay.stdout.pipe(inbound), writable: relay.stdin });
  const socket = tls.connect({ socket: wire, servername: "localhost", ca, minVersion: "TLSv1.2", maxVersion: "TLSv1.2", ALPNProtocols: [protocol] });
  const closed = once(relay, "close");
  let client;
  if (protocol === "http/1.1") socket.on("data", (data) => { delivered += data.length; });
  socket.on("error", () => {});
  try {
    const connected = await Promise.race([once(socket, "secureConnect").then(() => true), closed.then(() => false)]);
    verify(connected && socket.authorized && socket.alpnProtocol === protocol, "relay TLS");
    if (protocol === "h2") {
      client = require("node:http2").connect("https://localhost", { createConnection: () => socket });
      client.on("error", () => {});
      verify(await Promise.race([once(client, "remoteSettings"), closed.then(() => false)]), "HTTP/2 settings");
      drop = true;
      const stream = client.request({
        ":method": "POST", ":path": "/api/auth/" + action, ":authority": "localhost",
        origin: "https://localhost", "x-csrf-protection": "1", "content-type": "application/json",
        "content-length": String(Buffer.byteLength(body)), ...(cookie ? { cookie } : {}),
      });
      stream.on("error", () => {});
      stream.on("response", () => { delivered++; });
      stream.on("data", (data) => { delivered += data.length; });
      stream.end(body);
    } else {
      drop = true;
      socket.write(message);
    }
    const [code] = await closed;
    verify(code === 0 && discarded > 128 && delivered === 0, `delivery exit=${code} discarded=${discarded} received=${delivered}`);
  } finally {
    client?.destroy();
    socket.destroy();
    wire.destroy();
    if (relay.exitCode === null) relay.kill();
    await closed;
  }
}

module.exports = async function delivery({ name, ca, user, pass, pg, verify, token, curl, request }) {
  const control = token(await curl("login", "", { control: true, ip: 31 }));
  for (const protocol of ["http/1.1", "h2"]) {
    async function lose(action, cookie = "") {
      const body = action === "login" ? JSON.stringify({ username: user, password: pass }) : "{}";
      const message = [
        "POST /api/auth/" + action + " HTTP/1.1", "Host: localhost", "Connection: close",
        "Origin: https://localhost", "X-CSRF-Protection: 1", "Content-Type: application/json",
        ...(cookie ? ["Cookie: " + cookie] : []), "Content-Length: " + Buffer.byteLength(body), "", body,
      ].join("\r\n");
      await pg("baseline");
      await loseReply(name, ca, protocol, { action, cookie, body, message }, verify);
      await pg(action === "logout-all" ? "lost-all" : "lost-" + action);
      await request("me", control, 200, { ip: 31 });
    }
    const login = async () => token(await curl("login", "", { ip: protocol === "h2" ? 30 : 28 }));
    await lose("login");
    await request("me", "", 401);
    const old = await login();
    await request("me", old, 200);
    await lose("renew", old);
    await request("me", old, 401);
    const current = await login();
    await lose("logout", current);
    await request("me", current, 401);
    const first = await login(), second = await login();
    await lose("logout-all", first);
    await request("me", first, 401);
    await request("me", second, 401);
    console.log("PASS delivery isolation", protocol);
  }
  await request("logout", control, 200, { ip: 31 });
  console.log("PASS Caddy discarded TLS replies login renew logout logout-all, one commit each");
};
