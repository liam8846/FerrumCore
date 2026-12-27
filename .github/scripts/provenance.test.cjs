"use strict";
const {test}=require("node:test");
const assert=require("node:assert/strict");
const {createHash}=require("node:crypto");
const fs=require("node:fs"),path=require("node:path"),os=require("node:os");
const {artifacts}=require("./provenance.cjs");

test("候選摘要必須綁定建置來源、兩份二進位檔、鎖檔及所有契約",()=>{
  const base=fs.mkdtempSync(path.join(os.tmpdir(),"fc-artifacts-"));
  try {
    const identity={commit:"a".repeat(40),tree:"b".repeat(40)};
    const suffix=process.platform==="win32"?".exe":"";
    const files=[
      "Cargo.lock","target/release/ferrumcore-server"+suffix,"target/release/ferrumcore-migrator"+suffix,
      ...["inputs.json","plan.json","schema.json","default.json","example.json","migrations.txt"].map(x=>"target/rc/"+x)
    ];
    const rows=files.map((file,i)=>{
      const dir=path.dirname(path.join(base,file));
      fs.mkdirSync(dir,{recursive:true});
      const bytes=Buffer.alloc(65537+i,i);
      fs.writeFileSync(path.join(base,file),bytes,{flag:"wx"});
      const digest=createHash("sha256").update(bytes).digest("hex");
      return digest+(i%2?"  ":" *")+file;
    });
    const check=(entries,tree=identity.tree)=>artifacts([identity.commit,tree,...entries].join("\r\n"),identity,base,"target");
    assert.equal(check(rows).length,files.length-1);
    for(const omitted of rows)assert.throws(()=>check(rows.filter(row=>row!==omitted)),assert.AssertionError);
    assert.throws(()=>check([...rows,rows[0]]),assert.AssertionError);
    assert.throws(()=>check(rows,identity.commit),assert.AssertionError);
    assert.throws(()=>check(rows.map(row=>row.replace("target/rc/inputs","target/other/inputs"))),assert.AssertionError);
    fs.appendFileSync(path.join(base,"target/rc/inputs.json"),"x");
    assert.throws(()=>check(rows),assert.AssertionError);
  } finally {fs.rmSync(base,{recursive:true,force:true});}
});

test("Linux 與 Windows 完整供應鏈清單均須精確核對來源與公開產物",t=>{
  const base=fs.mkdtempSync(path.join(os.tmpdir(),"fc-supply-"));
  t.after(()=>fs.rmSync(base,{recursive:true,force:true}));
  const identity={commit:"1".repeat(40),tree:"2".repeat(40)};
  function record(file) {
    const data=Buffer.from("test "+file);
    fs.mkdirSync(path.dirname(path.join(base,file)),{recursive:true});
    fs.writeFileSync(path.join(base,file),data);
    return createHash("sha256").update(data).digest("hex")+"  "+file;
  }
  const common=["inputs.json","plan.json","schema.json","default.json","example.json","migrations.txt",
    "workspace.cdx.json","workspace.spdx.json"].map(name=>record("target/rc/"+name));
  common.push(record("Cargo.lock"));
  for(const host of ["x86_64-unknown-linux-gnu","aarch64-unknown-linux-gnu","x86_64-pc-windows-msvc"]){
    const windows=host.endsWith("msvc");
    const rows=common.concat(["server","migrator"].map(name=>record("target/release/ferrumcore-"+name+(windows?".exe":""))));
    if(!windows){
      rows.push(record("deploy/Dockerfile"),record("target/rc-inventory-ab12345678/image.tar"));
      for(const name of ["ferrumcore-server-"+host.replace(/gnu$/,"musl"),"container-linkage.txt","image.txt",
        "image.cdx.json","image.spdx.json","vulnerabilities.json"]) rows.push(record("target/rc/"+name));
    }
    const check=entries=>artifacts([identity.commit,identity.tree,...entries].join("\n"),identity,base,"target",{host,supply:true});
    assert.equal(check(rows).length,rows.length-1);
    for(const omit of rows)assert.throws(()=>check(rows.filter(row=>row!==omit)));
    assert.throws(()=>check(rows.concat(record("target/rc/unexpected.txt"))));
    if(!windows)for(const old of ["target/rc-inventory-ab12345678","deploy"]){
      assert.throws(()=>check(rows.map(row=>row.replace(old,"target/other"))));
    }
  }
});

test("只摘要影響候選建置的覆寫，拒絕以未稽核參數冒充相同輸入",()=>{
  const {buildInputs}=require("./provenance.cjs");
  const plain=buildInputs({});
  assert.match(plain,/^[a-f0-9]{64}$/);
  assert.equal(buildInputs({GITHUB_RUN_ID:"1",CARGO_REGISTRY_TOKEN:"unused"}),plain);
  for(const name of ["RUSTFLAGS","RUSTC","CARGO_PROFILE_RELEASE_LTO","CARGO_BUILD_TARGET","CARGO_ENCODED_RUSTFLAGS",
    "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER","CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS",
    "CARGO_BUILD_RUSTC_WRAPPER","RUSTC_WORKSPACE_WRAPPER"]){
    const value=buildInputs({[name]:"one"});
    assert.notEqual(value,plain);
    assert.notEqual(buildInputs({[name]:"two"}),value);
    assert.equal(buildInputs({[name]:"one",RUSTC:"x"}),buildInputs(Object.fromEntries(Object.entries({[name]:"one",RUSTC:"x"}).reverse())));
  }
});

test("兩份工作區物料清單只能記錄固定來源和鎖檔摘要且須保留相同的套件網址",t=>{
  const {verifyInventory}=require("./provenance.cjs");
  const parent=fs.realpathSync(os.tmpdir());
  const base=fs.mkdtempSync(path.join(parent,"fc-inventory-"));
  t.after(()=>{
    assert.ok(fs.lstatSync(base).isDirectory() && fs.realpathSync(base)===base && path.dirname(base)===parent);
    fs.rmSync(base,{recursive:true});
  });
  const lockfile=path.join(base,"Cargo.lock");
  fs.writeFileSync(lockfile,"fixture");
  const name="ferrumcore-workspace",version="sha256-"+createHash("sha256").update("fixture").digest("hex");
  const registry="registry+https://github.com/rust-lang/crates.io-index";
  const packages=[
    {name:"service",version:"0.1.0",source:null},
    {name:"lib",version:"1.2.0",source:registry},
    {name:"lib",version:"2.0.0+build",source:registry}
  ];
  const purl="pkg:cargo/lib@1.2.0",second="pkg:cargo/lib@2.0.0%2Bbuild";
  const cdx={metadata:{component:{name,version}},components:[
    {type:"library",name:"lib",version:"1.2.0",purl},
    {type:"library",name:"service",version:"0.1.0"},
    {type:"library",name:"lib",version:"2.0.0+build",purl:second},
    {type:"file",name:"/Cargo.lock"}
  ]};
  const spdx={name,documentNamespace:"https://anchore.com/syft/dir/"+name+"-01234567-89ab-cdef-0123-456789abcdef",
    packages:[
      {name,SPDXID:"SPDXRef-DocumentRoot-Directory-"+name,versionInfo:version},
      {name:"lib",versionInfo:"1.2.0",externalRefs:[{referenceType:"purl",referenceLocator:purl}]},
      {name:"lib",versionInfo:"2.0.0+build",externalRefs:[{referenceType:"purl",referenceLocator:second}]},
      {name:"service",versionInfo:"0.1.0"}
    ]};
  const verify=(a,b)=>{
    fs.writeFileSync(path.join(base,"workspace.cdx.json"),JSON.stringify(a));
    fs.writeFileSync(path.join(base,"workspace.spdx.json"),JSON.stringify(b));
    verifyInventory(base,lockfile,packages);
  };
  verify(cdx,spdx);
  const location="/temporary/private/deps";
  for(const change of [
    a=>{a.metadata.component.name=location},
    (a,b)=>{b.name=location},
    (a,b)=>{b.documentNamespace+=location},
    (a,b)=>{b.packages[0].name=location},
    (a,b)=>{b.packages.push({...b.packages[0],name:location})},
    a=>{a.metadata.component.version="old"},
    (a,b)=>{b.packages[0].versionInfo="old"},
    a=>{a.components.push({purl})},
    (a,b)=>{b.packages[1].externalRefs[0].referenceLocator="pkg:cargo/other@1"},
    (a,b)=>{a.components.splice(0,1);b.packages.splice(1,1)},
    (a,b)=>{a.components.splice(1,1);b.packages.pop()},
    (a,b)=>{a.components.push(a.components[0]);b.packages.push(b.packages[1])},
    (a,b)=>{a.components[0].version="1.3.0";b.packages[1].versionInfo="1.3.0"},
    (a,b)=>{a.components[0].purl="pkg:cargo/lib@1.3.0";b.packages[1].externalRefs[0].referenceLocator=a.components[0].purl},
    (a,b)=>{a.components[1].name="changed";b.packages[3].name="changed"},
    a=>{a.components[3].name=location},
    a=>{a.components[0].name=["lib"]},
    (a,b)=>{b.packages[1].versionInfo=["1.2.0"]},
    a=>{a.components.pop()},
    (a,b)=>{a.components=[];b.packages.pop()}
  ]){
    const a=structuredClone(cdx),b=structuredClone(spdx);
    change(a,b);
    assert.throws(()=>verify(a,b),error=>error instanceof assert.AssertionError && !error.message.includes(location));
  }
  verify(cdx,spdx);
  assert.throws(()=>verifyInventory(base,lockfile,[...packages,packages[0]]),/名稱與版本重複/);
  const unknown=packages.map(item=>item.version==="1.2.0"?{...item,source:"git+untrusted"}:item);
  assert.throws(()=>verifyInventory(base,lockfile,unknown),/來源不受支援/);
  fs.appendFileSync(lockfile,"changed");
  assert.throws(()=>verify(cdx,spdx),assert.AssertionError);
});

test("Grype 必須沿用高風險門檻、同一封存檔及隔離的相對路徑",()=>{
  const {scanInventory}=require("./provenance.cjs");
  const base="target/rc-inventory-00abcd1234",archive=base+"/image.tar";
  const report={
    source:{target:{userInput:archive}},matches:[],
    descriptor:{name:"grype",configuration:{"fail-on-severity":"high",db:{"cache-dir":base+"/db"}},
      db:{status:{valid:true,path:base+"/db/6/vulnerability.db"}}}
  };
  scanInventory(report,archive);
  for(const modify of [
    d=>{d.descriptor.db.status.path="/temporary/private/db/6/vulnerability.db"},
    d=>{d.descriptor.db.status.path=base+"/db/../db/6/vulnerability.db"},
    d=>{d.descriptor.configuration.db["cache-dir"]="/temporary/private/db"},
    d=>{d.descriptor.db.status.valid=false},
    d=>{d.descriptor.configuration["fail-on-severity"]="critical"},
    d=>{d.source.target.userInput=base+"/other.tar"},
    d=>{delete d.matches}
  ]){
    const changed=structuredClone(report);
    modify(changed);
    assert.throws(()=>scanInventory(changed,archive),
      error=>error instanceof assert.AssertionError && !error.message.includes("/temporary/private"));
  }
});
