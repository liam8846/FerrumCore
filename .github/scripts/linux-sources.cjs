"use strict";
const assert = require("node:assert/strict");
const {execFileSync,spawnSync} = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");

const manifests = ["Cargo.toml","Cargo.lock","rust-toolchain.toml",".cargo/config.toml","config/default.toml","crates/jwt/examples/public.json"];
const trees = ["crates","modules","apps","xtask","tests/postgres",".github/scripts","deploy",".sqlx"];

function accepted(name) {
  if (manifests.includes(name)) return true;
  if (!trees.some(dir => name.startsWith(dir+"/"))) return false;
  if (!/^[a-zA-Z0-9_.-]+(?:\/[a-zA-Z0-9_.-]+)+$/.test(name)) return false;
  if (name.split("/").some(part => [".","..","target",".git"].includes(part))) return false;
  return /(?:\.(?:rs|sql|cjs)|\/Cargo\.(?:toml|lock)|(?:^|\/)\.sqlx\/query-[a-zA-Z0-9_.-]*\.json)$/.test(name)
    || ["deploy/Caddyfile","deploy/Caddy.Dockerfile"].includes(name);
}

function inputNames() {
  const files = execFileSync("git",["ls-files","--cached","--others","--exclude-standard","-z",
    "--",...manifests,...trees],{encoding:"utf8",windowsHide:true}).split("\0").filter(accepted).sort();
  const dirs = new Set();
  for (const name of files) {
    for (let dir=path.dirname(name); dir!=="." && !dirs.has(dir); dir=path.dirname(dir)) {
      assert.ok(fs.lstatSync(dir).isDirectory(), "隔離輸入的父層不是一般目錄");
      dirs.add(dir);
    }
    const meta = fs.lstatSync(name);
    assert.ok(meta.isFile() && meta.size <= 4194304, "隔離輸入不是有界的一般檔案");
  }
  for (const name of manifests) assert.ok(files.includes(name), "隔離輸入缺少必要設定");
  assert.equal(new Set(files).size, files.length, "隔離輸入出現重複項目");
  return files;
}

function fingerprint(files=inputNames(),base=".") {
  let total = 0;
  const input = files.flatMap(name=>{
    const bytes = fs.readFileSync(path.join(base,name));
    total += bytes.length;
    assert.ok(total<=64*1024*1024,"量測輸入超過容量");
    return [Buffer.from(name+"\0"+bytes.length+"\0"),bytes];
  });
  const result = execFileSync("git",["hash-object","--stdin"],{
    input:Buffer.concat(input),encoding:"utf8",windowsHide:true,timeout:30000
  }).trim();
  assert.match(result,/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/);
  return result;
}

function snapshot(root) {
  const files = inputNames(), before = fingerprint(files);
  const entries = new Set();
  for (const name of files) {
    entries.add(name.split("/")[0]);
    const file = path.join(root,name);
    fs.mkdirSync(path.dirname(file),{recursive:true});
    fs.copyFileSync(name,file,fs.constants.COPYFILE_EXCL);
    assert.ok(fs.readFileSync(file).equals(fs.readFileSync(name)),"隔離來源不穩定");
  }
  assert.equal(fingerprint(files,root),before,"來源及隔離快照不同");
  assert.equal(fingerprint(),before,"封裝期間來源改變");
  return [...entries];
}

function archive(root,postgres=false) {
  const file = name => path.join(root,name);
  const options = {stdio:"pipe",windowsHide:true,maxBuffer:8*1024*1024,timeout:900000};
  const sync = postgres ? ["--sync","tests/postgres/Cargo.toml"] : [];
  execFileSync("cargo",["vendor","--locked","--offline","--versioned-dirs",...sync,file("vendor")],options);
  fs.mkdirSync(file("offline"));
  fs.writeFileSync(file("offline/config.toml"),'[source.crates-io]\nreplace-with="local"\n[source.local]\ndirectory="/work/vendor"\n');
  const sources = snapshot(root);
  const tar = spawnSync("tar",["-cf","inputs.tar",...sources,"vendor","offline"],{...options,cwd:root});
  if (tar.status!==0) throw new Error("隔離輸入封裝失敗，狀態 "+tar.status);
  return file("inputs.tar");
}

if (require.main === module) {
  assert.equal(process.argv.length,3);
  if (process.argv[2]==="--fingerprint") console.log(fingerprint());
  else {
    assert.equal(process.argv[2],"--snapshot");
    const base = path.resolve("target/measurement-inputs");
    fs.mkdirSync(base,{recursive:true});
    assert.equal(fs.realpathSync(base),path.join(fs.realpathSync("."),"target","measurement-inputs"));
    const dir = fs.mkdtempSync(path.join(base,"snapshot-"));
    snapshot(dir);
    const files = inputNames();
    const source = fingerprint(files,dir);
    assert.equal(source,fingerprint());
    fs.writeFileSync(dir+".json",JSON.stringify({source,files},null,2)+"\n",{flag:"wx"});
    console.log(JSON.stringify({source,count:files.length,dir}));
  }
}

module.exports = {accepted,inputNames,snapshot,archive,fingerprint};
