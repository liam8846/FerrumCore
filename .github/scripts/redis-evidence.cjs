const { spawn, spawnSync } = require("node:child_process");
const { createHash } = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const readline = require("node:readline");
const assert = require("node:assert/strict");
const { once } = require("node:events");

const {start,docker,run,key}=require("./redis-fixture.cjs");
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

function verifyServer({env,control}) {
  const server = path.resolve("target/release/ferrumcore-server" + (process.platform === "win32" ? ".exe" : ""));
  fs.mkdirSync(file("config"));
  const check = (enabled, variables, success, options = "") => {
    fs.writeFileSync(file("config/default.toml"), "version=1\n[modules.redis]\nenabled=" + enabled + "\n" + options);
    const result = spawnSync(server, ["--check"], {env:variables,cwd:root,timeout:8000,encoding:"utf8"});
    assert.equal(result.error, undefined);
    assert.equal(result.status, success ? 0 : 1);
    assert.ok(!result.stderr.includes(fs.readFileSync(file("service.pass"),"utf8")));
  };
  const clean = { SystemRoot:process.env.SystemRoot };
  check(false, clean, true);
  check(true, clean, false);
  check(true, {...env,FERRUM_REDIS_CA_FILE:file("other.crt")},false);
  check(true, env, true);
  check(true, env, true, "source_limit=true");
  const password=key();
  fs.writeFileSync(file("probe.pass"),password,{mode:0o600});
  const digest=createHash("sha256").update(password).digest("hex");
  password.fill(0);
  assert.equal(control("ACL","SETUSER","probe_only","reset","on","#"+digest,"-@all","+ping","+acl|whoami"),"OK");
  const probe={...env,FERRUM_REDIS_USER:"probe_only",FERRUM_REDIS_PASSWORD_FILE:file("probe.pass")};
  delete probe.FERRUM_REDIS_RUN_ID;
  delete probe.FERRUM_REDIS_EPOCH;
  check(true,probe,true);
  check(true,probe,false,"source_limit=true");
  assert.equal(control("ACL","DELUSER","probe_only"),1);
  check(true,{...env,FERRUM_REDIS_EPOCH:""},false,"source_limit=true");
  check(true,{...env,FERRUM_REDIS_RUN_ID:""},false,"source_limit=true");
  check(true, env, false, "login_limit=true");
  console.log("PASS server disabled required TLS checks");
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
  run("cargo", ["build","--locked","--release","-p","ferrumcore-server","--features","redis,metrics"],
    { timeout: 600000, stdio: "inherit" });
  run("cargo", ["build","--locked","--release","-p","ferrumcore-redis","--features","driver","--example","redis_check"],
    { timeout: 600000, stdio: "inherit" });
  if(process.argv[2]!=="--http-only") {
    await examples();
    fs.mkdirSync(file("joint"));
    await jointCapacity(file("joint"));
  }
  const node = await start(root);
  const {id,env}=node;
  try {
    node.provision("first-deployment");
    permissions(node);
    for (const change of [{ FERRUM_REDIS_HOST:"localhost" }, { FERRUM_REDIS_USER:"default" }, { FERRUM_REDIS_USER:"unknown" },
      { FERRUM_REDIS_USER:"unknown", FERRUM_REDIS_RUN_ID:undefined, FERRUM_REDIS_EPOCH:undefined },
      { FERRUM_REDIS_CA_FILE:file("other.crt") }, { FERRUM_REDIS_PASSWORD_FILE:file("wrong.pass") }]) {
      const wrong=Object.fromEntries(Object.entries({...env,...change}).filter(([,value])=>value!==undefined));
      run(binary, ["reject"], {env:wrong});
    }
    verifyServer(node);
    if(process.argv[2]==="--http-only") console.log("診斷模式，未執行驅動故障與容量測試");
    else await exercise(node);
    run("cargo",["build","--locked","--release","-p","ferrumcore-server","--features","redis,metrics,auth"],
      {timeout:600000,stdio:"inherit"});
    run("cargo",["run","--locked","--manifest-path","tests/postgres/Cargo.toml","--target-dir","target/pg-suite","--example","auth_e2e","--","--redis"],
      {timeout:600000,stdio:"inherit",env:{...process.env,...env,DRILL_REDIS_ID:id}});
    if(process.argv[2]!=="--http-only") {
      await lostReplies(node);
      corruptions(node);
      await continuity(node,root);
    }
  } finally {
    node.dispose();
  }
  if(process.argv[2]!=="--http-only")require("./redis-maintenance.cjs").verifyMaintenance(root);
}
main().catch(error => { console.error(error.message); process.exitCode = 1; })
  .finally(() => fs.rmSync(root, { recursive:true, force:true }));
