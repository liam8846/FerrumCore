const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");

const candidates = ["ferrumcore", ...[
  "config", "db", "db-postgres", "error", "health", "http", "jwt", "kernel", "metrics",
  "migration", "observability", "openapi", "redis", "runtime", "validation",
].map(name => "ferrumcore-" + name)].sort();
const excluded = ["xtask", "ferrumcore-server", "ferrumcore-migrator",
  "ferrumcore-module-auth", "ferrumcore-module-example"].sort();

function validate(plan, members, commit) {
  assert.equal(plan.commit, commit);
  assert.equal(plan.mode, "preview");
  assert.equal(plan.ready, false);
  assert.deepEqual([...plan.excluded].sort(), excluded);
  assert.deepEqual(plan.packages.map(pkg => pkg.name).sort(), candidates);
  assert.deepEqual(members.map(pkg => pkg.name).sort(), [...candidates, ...excluded].sort());
  for (const member of members) assert.deepEqual(member.publish, []);
  const seen = new Set();
  for (const pkg of plan.packages) {
    const member = members.find(item => item.name === pkg.name);
    assert.equal(pkg.version, member.version);
    assert.equal(pkg.approved, false);
    assert.equal(pkg.publish, false);
    assert.equal(pkg.verification, "pending");
    const dependencies = member.dependencies.filter(dep => dep.path && dep.kind !== "dev");
    assert.deepEqual(pkg.internal_dependencies, Object.fromEntries(dependencies.map(dep => [dep.name, dep.req])));
    for (const dep of dependencies) assert.ok(seen.has(dep.name), dep.name + " 必須排在 " + pkg.name + " 之前");
    seen.add(pkg.name);
  }
}

if (require.main === module) {
  const plan = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
  const { packages } = JSON.parse(execFileSync("cargo", [
    "metadata", "--frozen", "--no-deps", "--format-version", "1",
  ], { encoding: "utf8" }));
  const commit = execFileSync("git", ["rev-parse", "HEAD"], { encoding: "utf8" }).trim();
  validate(plan, packages, commit);
  for (const mutate of [
    p => p.packages.pop(),
    p => p.packages.splice(1, 1, p.packages[0]),
    p => p.packages.reverse(),
    p => p.excluded.pop(),
    p => { p.packages[0].publish = true; },
    p => { p.packages[0].internal_dependencies = { xtask: "*" }; },
  ]) {
    const changed = structuredClone(plan);
    mutate(changed);
    assert.throws(() => validate(changed, packages, commit), assert.AssertionError);
  }
}
