"use strict";
const assert = require("node:assert/strict");
const {test} = require("node:test");
const fs = require("node:fs"), os = require("node:os"), path = require("node:path");
const {accepted,inputNames,snapshot} = require("./linux-sources.cjs");
const {verifyOutput} = require("./postgres-linux.cjs");

test("隔離建置僅收錄允許的來源、設定及 SQLx 離線資料",()=>{
  for (const name of [".env","tests/postgres/ca.key","crates/jwt/examples/private.json","crates/ex/../file.rs","modules/x/target/file.rs",
    "modules/x/.git/file.rs","xtask/x.toml","apps/p.rs\n-T bad","apps/s.sql/","config/secret.toml","-C"])
    assert.equal(accepted(name),false);
  const files = inputNames();
  for (const name of ["config/default.toml",".cargo/config.toml","crates/jwt/examples/public.json","apps/server/src/main.rs",
    "tests/postgres/Cargo.lock",".github/scripts/postgres-linux.cjs","deploy/Caddyfile"])
    assert.ok(files.includes(name),name);
  for (const dir of ["crates/db-postgres","modules/auth"])
    assert.ok(files.some(name=>name.startsWith(dir+"/.sqlx/query-")));
});

test("建置快照逐檔等同允許清單，拒絕複寫",()=>{
  const root = fs.mkdtempSync(path.join(os.tmpdir(),"ferrum-sources-"));
  try {
    const entries = snapshot(root);
    const files = inputNames();
    assert.deepEqual(entries.sort(),[...new Set(files.map(name=>name.split("/")[0]))].sort());
    const actual = fs.readdirSync(root,{recursive:true,withFileTypes:true}).filter(e=>e.isFile())
      .map(e=>path.relative(root,path.join(e.parentPath,e.name)).split(path.sep).join("/")).sort();
    assert.deepEqual(actual,files);
    for(const name of files)assert.ok(fs.readFileSync(path.join(root,name)).equals(fs.readFileSync(name)));
    assert.throws(()=>snapshot(root),{code:"EEXIST"});
  } finally {
    fs.rmSync(root,{recursive:true,force:true});
  }
});

test("Linux 資料庫證據必須同時涵蓋實際版本、案例與非空成功結果",()=>{
  const success = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out";
  const first = "通過 PostgreSQL 16.16 pool_reuse";
  const second = "通過 PostgreSQL 16.16 auth";
  const cache = [0,64].map(size=>"通過 PostgreSQL 160016 同一連線三次重借，快取 "+size);
  const proof = "postgres.destination version=160016 tls=2 forbidden=4 unexpected_connections=0";
  const target = "通過 PostgreSQL 16.16 destination";
  const full = [first,target,proof,second,...cache,success];
  for (const invalid of [[],[proof,proof],[proof+" extra"],[" "+proof],[proof.replace("160016","170012")],
    [proof.replace("tls=2","tls=0")],[proof.replace("forbidden=4","forbidden=3")],[proof.replace("connections=0","connections=1")]])
    assert.throws(()=>verifyOutput([first,target,...invalid,second,...cache,success],"160016",false),/受控撥號/);
  assert.throws(()=>verifyOutput(full.filter(line=>line!==target),"160016",false));
  assert.throws(()=>verifyOutput([...full,target],"160016",false));
  verifyOutput(full,"160016",false);
  const heading = "test isolated_pool_and_auth_contracts ... ";
  verifyOutput([heading,...cache,first,target,proof,second,"ok",success],"160016",false);
  const attached = heading + cache[0];
  assert.throws(()=>verifyOutput([attached,cache[1],first,target,proof,second,"ok",success],"160016",false));
  assert.throws(()=>verifyOutput([attached,...full],"160016",false));
  for (const line of ["error: could not download","info: syncing channel updates","info: downloading 2 components"])
    assert.throws(()=>verifyOutput([...full,line],"160016",false));
  assert.throws(()=>verifyOutput([first,target,proof,second,success],"160016",false));
  for (const invalid of [[first,second],[first,success],[first,second,second,success],
    [first,second,success.replace("1 passed","0 passed")]])
    assert.throws(()=>verifyOutput([...invalid,target,proof,...cache],"160016",false));
  assert.throws(()=>verifyOutput(full,"170012",false));
  assert.throws(()=>verifyOutput(full,"160016",true));
  assert.throws(()=>verifyOutput(full,"180007",false));
});

test("Linux PostgreSQL 18 的完整契約須有實庫就緒紀錄",()=>{
  const cases="pool_reuse destination auth session_http upgrade concurrent history interrupted non_transactional rollback contention capacity permissions untrusted deadlock serialization commit schema";
  const lines=cases.split(" ").map(name=>"通過 PostgreSQL 18.7 "+name);
  for(const size of [0,64])lines.push("通過 PostgreSQL 180007 同一連線三次重借，快取 "+size);
  lines.push("postgres.destination version=180007 tls=2 forbidden=4 unexpected_connections=0");
  lines.push("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out");
  const event="session_http.readiness 200 503 200 outage_probe_ms=0 recovery_probe_ms=1";
  const limits="session_http.mutations sources_added=2 per_ip=0 global=0 login_denied=1";
  for(const invalid of [[],[limits,limits],[limits+" extra"],[limits.replace("per_ip=0","per_ip=1")],
    [limits.replace("added=2","added=1")],[limits.replace("global=0","global=1")],[limits.replace("denied=1","denied=0")]]){
    assert.throws(()=>verifyOutput([...lines,event,...invalid],"180007",false),/限流/);
  }
  lines.push(limits);
  const schema="schema.queries checked=34 generated=34 identical=true";
  for(const invalid of [[],[schema,schema],[" "+schema],[schema+" extra"],[schema.replace("true","false")],
    [schema.replace("generated=34","generated=33")],[schema.replaceAll("34","0")],
    [schema.replaceAll("34","9007199254740992")]])
    assert.throws(()=>verifyOutput([...lines,event,...invalid],"180007",false),/離線查詢/);
  lines.push(schema);
  verifyOutput([...lines,event],"180007",false);
  for(const sample of [[],["探針輪詢至觀察到 HTTP 200 共 201 ms"],[event,event],[event.replace("503","200")]])
    assert.throws(()=>verifyOutput([...lines,...sample],"180007",false),/就緒/);
});
