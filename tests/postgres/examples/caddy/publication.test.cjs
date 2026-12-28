"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const { publish, acknowledged } = require("./publication.cjs");

test("未確認的發布不可重播或改寫舊設定", async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ferrum-publication-"));
  const file = path.join(dir, "default.toml");
  const pending = path.join(dir, "default.next");
  fs.writeFileSync(file, "first", { flag: "wx" });
  t.after(() => {
    fs.unlinkSync(pending);
    fs.unlinkSync(file);
    fs.rmdirSync(dir);
  });
  let calls = 0;
  await assert.rejects(publish(dir, "second", async () => {
    calls++;
    throw new Error("結果未明");
  }), /結果未明/);
  assert.equal(calls, 1);
  assert.equal(fs.readFileSync(file, "utf8"), "first");
  assert.equal(fs.readFileSync(pending, "utf8"), "second");
  await assert.rejects(publish(dir, "third", async () => { calls++; }), { code: "EEXIST" });
  assert.equal(calls, 1);
});

test("只有完整且唯一的正確事件能確認該次發布", () => {
  const event = (name, code) => JSON.stringify({fields:{event:name,error_code:code}}) + "\n";
  const reason = "config.invalid_value";
  const rejected = event("reload.rejected", reason);
  const applied = event("reload.applied");
  assert.equal(acknowledged(rejected.slice(0, -1), reason), false);
  assert.equal(acknowledged(event("server.ready", reason), reason), false);
  assert.equal(acknowledged(rejected, reason), true);
  assert.equal(acknowledged(applied), true);
  for (const s of [applied, rejected + rejected, rejected + applied, event("reload.rejected", "server.unstable_source")])
    assert.throws(() => acknowledged(s, reason), /非預期/);
  assert.throws(() => acknowledged(rejected), /非預期/);
  assert.throws(() => acknowledged("invalid\n"), /無法確認/);
});
