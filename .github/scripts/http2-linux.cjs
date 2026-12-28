const fs=require("node:fs"),os=require("node:os"),path=require("node:path");
const {execFileSync}=require("node:child_process");
const assert=require("node:assert/strict");
const {rust,node,scm,toolchain}=require("./linux-images.cjs");
const root=fs.mkdtempSync(path.join(os.tmpdir(),"ferrum-h2-"));
const file=name=>path.join(root,name);
const run=(cmd,args,stdio="inherit",cwd=process.cwd())=>execFileSync(cmd,args,{cwd,stdio,encoding:"utf8",timeout:900000,windowsHide:true});
const docker=(...args)=>run("docker",args);
function container(image,script,task,memory="512m"){
  const id=run("docker",["create","--network","none","--cpus","2","--memory",memory,"--memory-swap",memory,"-w","/work",image,"sh","-ec",script],
    ["ignore","pipe","inherit"]).trim();
  assert.match(id,/^[a-f0-9]{64}$/);
  try{task(id);}finally{docker("rm","-f",id);}
}
function execute(id){
  docker("start","-a",id);
  assert.equal(run("docker",["inspect","-f","{{.State.ExitCode}}",id],"pipe").trim(),"0");
}
function build(mode){
  require("./linux-sources.cjs").archive(root);
  const setup=toolchain+"tar -xf /inputs.tar; ";
  if(mode==="stack"){
    container(rust,setup+"cargo build --offline --locked -j 6 --release -p ferrumcore-server --all-features --bin ferrumcore-server --example commit_unknown_fixture",id=>{
      docker("cp",file("inputs.tar"),id+":/inputs.tar");
      execute(id);
      docker("cp",id+":/work/target/release/ferrumcore-server",file("server"));
      docker("cp",id+":/work/target/release/examples/commit_unknown_fixture",file("commit-unknown-fixture"));
    },"5g");
    return;
  }
  if(mode)return measure(setup,mode);
  const checks="rustc --edition 2024 -D warnings -O .github/scripts/tcp-control.rs -o /work/control; /work/control > /work/control.csv; "+
    "cargo test --offline --locked -j 4 --release -p ferrumcore-http --features http2 --lib server::h2; ";
  container(rust,setup+checks+"cargo build --offline --locked -j 6 --release -p ferrumcore-server --features http2,example,jwt",id=>{
    docker("cp",file("inputs.tar"),id+":/inputs.tar");
    execute(id);
    docker("cp",id+":/work/target/release/ferrumcore-server",file("server"));
    docker("cp",id+":/work/control.csv",file("control.csv"));
    run(process.execPath,[".github/scripts/tcp-summary.cjs",file("control.csv")]);
  },"5g");
}
function measure(setup,mode){
  const output=fs.mkdtempSync(path.resolve("target/linux-release-"));
  console.log("Linux 證據",output);
  const command=setup+`
    chmod 755 /usr/local/bin/git
    git init -q --template=
    git --version
    mkdir -p target/benchmarks
    rustc --edition 2024 -D warnings -O .github/scripts/tcp-control.rs -o target/control
    { uname -srmo; rustc -Vv; cargo -V; sha256sum Cargo.lock config/default.toml; cat /sys/fs/cgroup/cpu.max /sys/fs/cgroup/memory.max; } > target/benchmarks/limits.txt
    target/control > target/benchmarks/control.csv
    cargo xtask ${mode}
  `;
  container(scm,"true",id=>docker("cp",id+":/usr/bin/git",file("git")));
  container(rust,command,id=>{
    docker("cp",file("git"),id+":/usr/local/bin/git");
    docker("cp",file("inputs.tar"),id+":/inputs.tar");
    try {execute(id);}finally{docker("cp",id+":/work/target/benchmarks/.",output);}
  },"3g");
  run(process.execPath,[".github/scripts/tcp-summary.cjs",path.join(output,"control.csv")]);
  if(mode==="pipeline"){
    container(node,"node /pipeline-control.cjs",id=>{
      docker("cp",".github/scripts/pipeline-control.cjs",id+":/pipeline-control.cjs");
      execute(id);
    });
    return;
  }
  const soak=mode==="soak";
  const dirs=fs.readdirSync(output).filter(name=>name.startsWith(soak?"soak-":"run-"));
  assert.equal(dirs.length,1);
  const summary=run(process.execPath,[".github/scripts/http-evidence.cjs",path.join(output,dirs[0]),"--current",...(soak?["--soak"]:[])],["ignore","pipe","inherit"]);
  fs.writeFileSync(path.join(output,"summary.json"),summary);
  fs.writeFileSync(path.join(output,"host.json"),run(process.execPath,[".github/scripts/platform.cjs"],"pipe"));
  fs.writeFileSync(path.join(output,"image.txt"),[rust,scm].join("\n")+"\n");
  console.log(summary);
}
function caddy(){
  const image=run("docker",["build","--quiet","-f","deploy/Caddy.Dockerfile","deploy"],["ignore","pipe","inherit"]).trim();
  assert.match(image,/^sha256:[a-f0-9]{64}$/);
  container(image,"true",id=>docker("cp",id+":/usr/bin/caddy",file("caddy")));
}
function test(){
  caddy();
  const setup="mkdir -p target/release; cp /server target/release/ferrumcore-server; chmod 700 target/release/ferrumcore-server; ";
  container(node,setup+"chmod 700 /caddy; node /http2-loopback.cjs; node /http2-evidence.cjs; node /http2-caddy.cjs; node /http2-measure.cjs",id=>{
    docker("cp",file("server"),id+":/server");
    docker("cp",file("caddy"),id+":/caddy");
    docker("cp","deploy/Caddyfile",id+":/Caddyfile");
    docker("cp",".github/scripts/http2-loopback.cjs",id+":/http2-loopback.cjs");
    docker("cp",".github/scripts/http2-caddy.cjs",id+":/http2-caddy.cjs");
    docker("cp",".github/scripts/http2-evidence.cjs",id+":/http2-evidence.cjs");
    docker("cp",".github/scripts/http2-measure.cjs",id+":/http2-measure.cjs");
    docker("cp","tests/postgres/examples/usage.cjs",id+":/usage.cjs");
    execute(id);
  });
}
try{
  const mode=process.argv[2]?.slice(2);
  assert.ok(process.argv.length===2 || (process.argv.length===3 && ["--benchmark","--pipeline","--soak","--stack"].includes(process.argv[2])));
  fs.mkdirSync("target",{recursive:true});
  build(mode);
  if(!mode)test();
  if(mode==="stack"){
    caddy();
    run(path.resolve("target/pg-suite/debug/examples/auth_e2e"+(process.platform==="win32"?".exe":"")),["--stack",root]);
  }
} finally{
  fs.rmSync(root,{recursive:true,force:true});
}
