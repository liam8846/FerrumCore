const { spawn, spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const readline = require("node:readline");
const assert = require("node:assert/strict");
const { once } = require("node:events");

const {start,docker,run}=require("./redis-fixture.cjs");
const {docCases,docCounts,docResults,confirmed,binary,permissions,corruptions,capacity,jointCapacity,verifyExpiry,lostReplies,continuity}=require("./redis-faults.cjs");
const root = fs.mkdtempSync(path.join(os.tmpdir(), "ferrum-redis-"));
const file = name => path.join(root, name);
async function exercise(node) {
  const {id,env}=node;
  const child = spawn(binary, [], { env, stdio: ["pipe","pipe","inherit"], timeout: 105000 });
  const exit = once(child, "close");
  const results = [];
  let times, reclaimed=false;
  try {
    for await (const line of readline.createInterface({ input: child.stdout })) {
      if (line === "full") {
        times=capacity(node);
        child.stdin.write("ok\n");
      } else if(line==="uneven" || line==="reclaimed") {
        assert.ok(times && !reclaimed);
        verifyExpiry(node,line,times);
        reclaimed=line==="reclaimed";
        child.stdin.write("ok\n");
      } else if (line === "pause" || line === "resume") {
        docker(line === "pause" ? "pause" : "unpause", id);
        child.stdin.write("ok\n");
      } else if (/^(PING |QUOTA |PASS )/.test(line)) {
        results.push(line);
      } else throw new Error("非預期輸出");
    }
    assert.equal((await exit)[0], 0);
    assert.equal(results.length, 3);
    assert.ok(reclaimed);
    for (const row of results) console.log(row);
  } finally {
    if (child.exitCode === null) child.kill();
  }
}

async function examples() {
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),"ferrum-redis-doc-"));
  let node;
  try {
    node=await start(dir);
    node.provision("first-deployment");
    const loginFields=key=>node.control("HLEN","ferrum:quota:v2:login:"+key);
    for(const replica of ["a","b"]) assert.equal(loginFields(replica),1);
    const execute=cases=>{
      const filter=cases.length===1?[cases[0][0]]:[];
      const before=docCounts(node.control);
      const test=spawnSync("cargo",["test","--locked","--doc","-p","ferrumcore-redis","--features","driver",
        ...filter,"--","--nocapture","--test-threads=1"],{
        env:{...process.env,...node.env,CARGO_TERM_COLOR:"never",FERRUM_REDIS_ISOLATED_DOCS:dir},
        encoding:"utf8",timeout:600000,stdio:["ignore","pipe","pipe"],windowsHide:true,maxBuffer:1048576});
      assert.equal(test.error,undefined);
      assert.equal(test.status,0,"隔離 Redis 文件範例未完成");
      const after=docCounts(node.control);
      docResults(test.stdout,cases,before,after);
      console.log("PASS live Redis doctests",filter[0]??"all","ping/eval/hsetex",after.map((n,i)=>n-before[i]).join("/"));
    };
    for(const item of docCases) execute([item]);
    for(const replica of ["a","b"]) assert.equal(loginFields(replica),2);
    confirmed(node.control,[203,0,113,49],undefined,4000);
    execute(docCases);
    for(const replica of ["a","b"]) assert.equal(loginFields(replica),2);
    console.log("PASS 5 live TLS Redis doctests with both login debits verified");
  } finally {
    try { node?.dispose(); } finally { fs.rmSync(dir,{recursive:true,force:true}); }
  }
}

async function main() {
  run("cargo", ["build","--locked","--release","-p","ferrumcore-redis","--features","driver","--example","redis_check"],
    { timeout: 600000, stdio: "inherit" });
  await examples();
  fs.mkdirSync(file("joint"));
  await jointCapacity(file("joint"));
  const node = await start(root);
  const {env}=node;
  try {
    node.provision("first-deployment");
    permissions(node);
    for (const change of [{ FERRUM_REDIS_HOST:"localhost" }, { FERRUM_REDIS_USER:"default" }, { FERRUM_REDIS_USER:"unknown" },
      { FERRUM_REDIS_USER:"unknown", FERRUM_REDIS_RUN_ID:undefined, FERRUM_REDIS_EPOCH:undefined },
      { FERRUM_REDIS_CA_FILE:file("other.crt") }, { FERRUM_REDIS_PASSWORD_FILE:file("wrong.pass") }]) {
      const wrong=Object.fromEntries(Object.entries({...env,...change}).filter(([,value])=>value!==undefined));
      run(binary, ["reject"], {env:wrong});
    }
    await exercise(node);
    await lostReplies(node);
    corruptions(node);
    await continuity(node,root);
  } finally {
    node.dispose();
  }
  require("./redis-maintenance.cjs").verifyMaintenance(root);
}
main().catch(error => { console.error(error.message); process.exitCode = 1; })
  .finally(() => fs.rmSync(root, { recursive:true, force:true }));
