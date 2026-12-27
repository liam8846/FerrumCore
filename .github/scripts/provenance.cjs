"use strict";
const fs = require("node:fs");
const path = require("node:path");
const {createHash} = require("node:crypto");
const {execFileSync} = require("node:child_process");
const assert = require("node:assert/strict");
const {fingerprint} = require("./linux-sources.cjs");

const root = "target/rc";
const inputs = [
  "Cargo.lock","rust-toolchain.toml","deploy/Dockerfile",".github/workflows/ci.yml",
  ".github/scripts/rc.sh",".github/scripts/rc-plan.cjs",".github/scripts/supply.sh",
  ".github/scripts/provenance.cjs",".github/scripts/linux-sources.cjs"
];
const git=(...args)=>execFileSync("git",args,{encoding:"utf8",timeout:30000,windowsHide:true}).trim();
function digest(file) {
  assert.ok(fs.lstatSync(file).isFile());
  const fd=fs.openSync(file,"r");
  const data=Buffer.alloc(65536);
  const hash=createHash("sha256");
  try {
    for(let bytes;(bytes=fs.readSync(fd,data))!==0;)hash.update(data.subarray(0,bytes));
    return hash.digest("hex");
  } finally {fs.closeSync(fd);}
}

function buildInputs(env=process.env) {
  const pattern=/^(?:RUSTFLAGS|RUSTC(?:_WRAPPER|_WORKSPACE_WRAPPER)?|CARGO_ENCODED_RUSTFLAGS|CARGO_BUILD_(?:RUSTFLAGS|RUSTC(?:_WRAPPER|_WORKSPACE_WRAPPER)?|TARGET)|CARGO_PROFILE_RELEASE_.+|CARGO_TARGET_.+_(?:RUSTFLAGS|LINKER))$/i;
  const entries=Object.keys(env).filter(name=>pattern.test(name)).sort().map(name=>[name,env[name]]);
  return createHash("sha256").update(JSON.stringify(entries)).digest("hex");
}

function toolchain() {
  const probe=program=>execFileSync(program,["-vV"],{encoding:"utf8",windowsHide:true,timeout:30000}).trim().replaceAll("\r\n","\n");
  const rustc=probe("rustc"),cargo=probe("cargo");
  assert.match(rustc,/^rustc 1\.100\.1 /);
  assert.match(cargo,/^cargo 1\.100\.1 /);
  const host=rustc.match(/^host: (\S+)$/m)[1];
  assert.equal(cargo.match(/^host: (\S+)$/m)[1],host);
  return {host,rustc,cargo,overrides_sha256:buildInputs()};
}

function capture() {
  assert.ok(!fs.existsSync("config/local.toml"),"候選預演不得套用本機設定");
  assert.ok(!Object.keys(process.env).some(k=>/^FERRUM__/i.test(k)),"候選預演不得繼承執行期覆寫");
  const commit=git("rev-parse","HEAD"),tree=git("rev-parse","HEAD^{tree}");
  const dirty=git("status","--porcelain","--untracked-files=all").length>0;
  if(process.env.GITHUB_SHA)assert.equal(commit,process.env.GITHUB_SHA);
  if(process.env.GITHUB_ACTIONS==="true")assert.equal(dirty,false,"CI 來源有未提交變更");
  return {commit,tree,dirty,build:toolchain(),source:fingerprint(),inputs:inputs.map(name=>({name,sha256:digest(name)}))};
}

function checked() {
  const recorded=JSON.parse(fs.readFileSync(root+"/inputs.json","utf8"));
  const current=capture();
  assert.deepEqual(current,recorded,"候選建置後的來源已改變");
  return current;
}

function workspaceInventory(directory) {
  const before=digest("Cargo.lock");
  let metadata;
  try {
    metadata=JSON.parse(execFileSync("cargo",["metadata","--frozen","--all-features","--format-version","1"],{
      encoding:"utf8",stdio:["ignore","pipe","ignore"],timeout:120000,maxBuffer:33554432,windowsHide:true
    }));
  } catch {
    throw new Error("無法以離線鎖定的 Cargo 套件圖核對物料清單");
  }
  assert.ok(metadata.version===1 && digest("Cargo.lock")===before,"Cargo 物料來源不穩定");
  verifyInventory(directory,"Cargo.lock",metadata.packages);
}

function packageIndex(packages) {
  assert.ok(Array.isArray(packages) && packages.length>0,"Cargo 套件圖空白");
  const expected=new Map();
  for(const {name,version,source} of packages) {
    assert.ok(source===null || source==="registry+https://github.com/rust-lang/crates.io-index",
      "Cargo 套件來源不受支援");
    const key=name+"@"+version;
    assert.ok(!expected.has(key),"Cargo 套件名稱與版本重複");
    expected.set(key,source===null ? [] : ["pkg:cargo/"+name+"@"+encodeURIComponent(version)]);
  }
  return expected;
}

function checkPackages(expected,items,fields) {
  const remaining=new Map(expected);
  for(const item of items) {
    const [name,version,purls]=fields(item);
    assert.ok(typeof name==="string" && typeof version==="string","物料清單套件的名稱及版本必須是字串");
    const key=name+"@"+version;
    const known=remaining.get(key);
    assert.ok(known && known.length===purls.length && known.every((value,i)=>value===purls[i]),
      "物料清單有錯誤、額外或重複的 Cargo 套件");
    remaining.delete(key);
  }
  assert.ok(remaining.size===0,"物料清單缺少 Cargo 套件");
}

function verifyInventory(directory,lockfile,packages) {
  const read=format=>{
    const file=path.join(directory,"workspace."+format+".json");
    const entry=fs.lstatSync(file);
    assert.ok(entry.isFile() && entry.size>0 && entry.size<=16777216,"工作區物料清單大小或型別不符");
    return JSON.parse(fs.readFileSync(file,"utf8"));
  };
  const cdx=read("cdx"),spdx=read("spdx");
  const name="ferrumcore-workspace",version="sha256-"+digest(lockfile);
  const source=cdx.metadata?.component;
  assert.ok(source?.name===name && source.version===version,"CycloneDX 來源未綁定工作區鎖檔");
  assert.ok(spdx.name===name && typeof spdx.documentNamespace==="string" &&
    /^https:\/\/anchore\.com\/syft\/dir\/ferrumcore-workspace-[a-f0-9-]+$/.test(spdx.documentNamespace),
    "SPDX 文件名稱或命名空間不符");
  const roots=spdx.packages.filter(item=>item.SPDXID?.startsWith("SPDXRef-DocumentRoot-Directory-"));
  assert.ok(roots.length===1 && roots.every(item=>item.SPDXID==="SPDXRef-DocumentRoot-Directory-ferrumcore-workspace" &&
    item.name===name && item.versionInfo===version),
    "SPDX 根項目未綁定工作區鎖檔");
  const first=cdx.components.map(item=>item.purl).filter(Boolean).sort();
  const second=spdx.packages.flatMap(item=>item.externalRefs??[])
    .filter(ref=>ref.referenceType==="purl").map(ref=>ref.referenceLocator).sort();
  assert.ok(first.length>0 && first.length===second.length &&
    first.every((value,index)=>typeof value==="string" && value.startsWith("pkg:cargo/") && value===second[index]),
    "工作區物料清單的套件網址缺少或不一致");
  const expected=packageIndex(packages);
  const files=cdx.components.filter(item=>item.type!=="library");
  assert.ok(files.length===1 && files[0].type==="file" && files[0].name==="/Cargo.lock" && files[0].purl===undefined,
    "CycloneDX 僅允許鎖檔和 Cargo 套件");
  checkPackages(expected,cdx.components.filter(item=>item.type==="library"),
    item=>[item.name,item.version,item.purl===undefined ? [] : [item.purl]]);
  checkPackages(expected,spdx.packages.filter(item=>item!==roots[0]),
    item=>[item.name,item.versionInfo,(item.externalRefs??[]).filter(ref=>ref.referenceType==="purl").map(ref=>ref.referenceLocator)]);
}

function scanInventory(report,archive) {
  assert.ok(/^target\/rc-inventory-[A-Za-z0-9]{10}\/image\.tar$/.test(archive),"容器封存路徑無效");
  const location=path.posix.dirname(archive)+"/db";
  const {descriptor,source,matches}=report;
  const details=descriptor?.db?.status;
  const settings=descriptor?.configuration;
  assert.ok(descriptor?.name==="grype" && settings?.["fail-on-severity"]==="high" &&
    source?.target?.userInput===archive && Array.isArray(matches) && details?.valid===true,
    "映像掃描來源、門檻或漏洞資料庫無效");
  assert.ok(settings?.db?.["cache-dir"]===location && typeof details.path==="string" &&
    details.path.startsWith(location+"/") && /^\d+\/vulnerability\.db$/.test(details.path.slice(location.length+1)),
    "映像掃描報告包含非預期的快取路徑");
}

function artifacts(evidence,identity,workspace=".",target=process.env.CARGO_TARGET_DIR??"target",options={}) {
  const lines=evidence.split(/\r?\n/);
  assert.deepEqual(lines.slice(0,2),[identity.commit,identity.tree]);
  const host=options.host??(process.platform==="win32"?"x86_64-pc-windows-msvc":"x86_64-unknown-linux-gnu");
  assert.match(host,/^(?:x86_64-pc-windows-msvc|(?:aarch64|x86_64)-unknown-linux-gnu)$/);
  const suffix=host.endsWith("msvc")?".exe":"";
  const binaries=["server","migrator"].map(name=>"ferrumcore-"+name+suffix);
  const required=new Set([...binaries,"Cargo.lock","inputs.json","plan.json","schema.json","default.json","example.json","migrations.txt"]);
  const reports=["workspace.cdx.json","workspace.spdx.json"];
  if(!suffix)reports.push("ferrumcore-server-"+host.replace(/gnu$/,"musl"),"container-linkage.txt","image.tar","image.txt",
    "Dockerfile","image.cdx.json","image.spdx.json","vulnerabilities.json");
  const allowed=new Set([...required,...reports]);
  if(options.supply)for(const report of reports)required.add(report);
  const seen=new Set();
  const output=[];
  const bin=path.resolve(workspace,target,"release");
  for(const line of lines) {
    const match=line.match(/^([a-f0-9]{64}) [ *](.+)$/);
    if(!match)continue;
    const [,sha256,file]=match;
    const name=path.basename(file);
    assert.ok(allowed.has(name),"候選摘要含有未列入的產物");
    let expected=path.resolve(workspace,binaries.includes(name)?bin:root,name);
    if(name==="Cargo.lock")expected=path.resolve(workspace,name);
    if(name==="Dockerfile")expected=path.resolve(workspace,"deploy",name);
    if(name==="image.tar"){
      assert.match(file,/^target\/rc-inventory-[A-Za-z0-9]{10}\/image\.tar$/);
      expected=path.resolve(workspace,file);
      assert.ok(fs.lstatSync(path.dirname(expected)).isDirectory());
    }
    assert.ok(path.resolve(workspace,file)===expected,"候選產物路徑不符");
    assert.ok(!seen.has(name),"候選摘要重複");
    seen.add(name);
    assert.equal(digest(expected),sha256);
    required.delete(name);
    if(name!=="Cargo.lock")output.push({name,sha256});
  }
  assert.equal(required.size,0,"候選摘要不完整");
  return output;
}

function main(mode) {
  if(mode==="--capture"){
    console.log(JSON.stringify(capture(),null,2));
    return;
  }
  const identity=checked();
  if(mode==="--verify")return;
  assert.ok(mode===undefined || mode==="--supply");
  const evidence=fs.readFileSync(root+"/evidence.txt","utf8");
  const status=process.env.RC_JOB_STATUS??"local";
  assert.ok(["success","failure","cancelled","local"].includes(status));
  const host=evidence.match(/^host: (\S+)/m)[1];
  assert.equal(host,identity.build.host);
  const supply=status==="success" || mode==="--supply";
  if(supply)workspaceInventory(root);
  const record={
    signed:false,...identity,verification:status,run:process.env.GITHUB_RUN_ID,attempt:process.env.GITHUB_RUN_ATTEMPT,
    target:host,supply_complete:supply,
    evidence:digest(root+"/evidence.txt"),artifacts:artifacts(evidence,identity,".",undefined,{host,supply})
  };
  fs.writeFileSync(root+"/provenance.json",JSON.stringify(record,null,2)+"\n");
}

module.exports={artifacts,buildInputs,workspaceInventory,verifyInventory,scanInventory};
if(require.main===module)main(process.argv[2]);
