"use strict";
const {execFileSync}=require("node:child_process");
const fs=require("node:fs"),os=require("node:os"),path=require("node:path");
const assert=require("node:assert/strict");
const cli=process.argv[2];
assert.equal(process.argv.length,3);
assert.ok(path.isAbsolute(cli));
const tmp=fs.realpathSync(os.tmpdir());
const scratch=fs.mkdtempSync(path.join(tmp,"ferrum-exports-"));
const env={...process.env};
for(const name of ["CARGO_BUILD_TARGET_DIR","CARGO_BUILD_BUILD_DIR","CARGO_TARGET_DIR"])delete env[name];

function cargo(cwd,args,pipe=false){
  return execFileSync("cargo",args,{cwd,encoding:"utf8",stdio:["ignore",pipe?"pipe":"inherit","inherit"],
    timeout:900000,windowsHide:true,env,maxBuffer:16*1024*1024});
}

function verifySources(cwd){
  const data=JSON.parse(cargo(cwd,["metadata","--locked","--format-version","1"],true));
  assert.equal(fs.realpathSync(data.workspace_root),fs.realpathSync(cwd));
  for(const pkg of data.packages){
    if(pkg.source!==null)continue;
    const relative=path.relative(fs.realpathSync(cwd),fs.realpathSync(pkg.manifest_path));
    assert.ok(!path.isAbsolute(relative)&&relative.split(path.sep).at(0)!=="..");
  }
}

function verify(cwd,name){
  execFileSync(cli,["template",name,cwd],{stdio:"inherit",timeout:30000,windowsHide:true});
  verifySources(cwd);
  const build=(...options)=>cargo(cwd,["build","--locked","--workspace",...options]);
  build();
  build("--no-default-features");
  if(name==="standard"){
    for(const set of ["redis","jwt","http2","redis,jwt","jwt,http2","redis,http2","redis,jwt,http2"]){
      console.log("standard --no-default-features --features",set);
      build("--no-default-features","--features",set);
    }
  }
  build("--all-features");
  cargo(cwd,["test","--locked","--workspace","--all-features"]);
  console.log("PASS",name,"standalone workspace, local sources, builds and tests");
}

try{
  for(const name of ["minimal","standard"])verify(path.join(scratch,name),name);
}finally{
  assert.equal(path.dirname(fs.realpathSync(scratch)),tmp);
  assert.ok(path.basename(scratch).startsWith("ferrum-exports-"));
  fs.rmSync(scratch,{recursive:true,force:true});
}
