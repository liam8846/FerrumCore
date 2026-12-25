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
  assert.equal(lifecycle([...sequence].reverse()).ok, false);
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
