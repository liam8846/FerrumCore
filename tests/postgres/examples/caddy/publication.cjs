"use strict";
const fs = require("node:fs");
const path = require("node:path");
const assert = require("node:assert/strict");

async function publish(dir, value, commit) {
  const file = path.join(dir, "default.toml");
  const original = fs.readFileSync(file, "utf8");
  const reader = fs.openSync(file, "r");
  try {
    fs.writeFileSync(path.join(dir, "default.next"), value, { flag: "wx", mode: 0o600 });
    await commit();
    assert.notEqual(fs.fstatSync(reader, {bigint:true}).ino, fs.statSync(file, {bigint:true}).ino);
    assert.equal(fs.readFileSync(reader, "utf8"), original);
    assert.equal(fs.readFileSync(file, "utf8"), value);
    assert.deepEqual(fs.readdirSync(dir), ["default.toml"]);
  } finally {
    fs.closeSync(reader);
  }
}

function acknowledged(log, rejection) {
  const lines = log.split(/\r?\n/);
  lines.pop();
  let observed = false;
  for (const line of lines) {
    let fields;
    try {
      fields = JSON.parse(line).fields;
    } catch {
      throw new Error("無法確認重載事件");
    }
    if (!["reload.applied", "reload.rejected"].includes(fields?.event)) continue;
    const expected = rejection === undefined ? "reload.applied" : "reload.rejected";
    if (observed || fields.event !== expected || fields.error_code !== rejection)
      throw new Error("非預期的重載結果");
    observed = true;
  }
  return observed;
}

module.exports = { publish, acknowledged };
