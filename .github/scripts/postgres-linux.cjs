"use strict";
const assert = require("node:assert/strict");
const {execFileSync,spawnSync} = require("node:child_process");
const fs = require("node:fs"), os = require("node:os"), path = require("node:path");
const {archive} = require("./linux-sources.cjs");
const {rust,toolchain} = require("./linux-images.cjs");
const {benchmark,measured,guest,recovery,mutationLimits,schemaEvidence,destinationEvidence} = require("./auth-evidence.cjs");

const label = "io.ferrumcore.test";
const idPattern = /^[a-f0-9]{64}$/;
const versions = new Map([["160016","16.16"],["170012","17.12"],["180007","18.7"]]);
const common = toolchain+"export CARGO_BUILD_JOBS=2; ";
const suite = "cargo test --frozen --manifest-path tests/postgres/Cargo.toml --target-dir target/pg-suite --no-default-features --test suite ";
const options = {stdio:"inherit",windowsHide:true,timeout:1500000};
const docker = (...args) => execFileSync("docker",args,{...options,stdio:["ignore","pipe","inherit"],encoding:"utf8"}).trim();

function withClient(volume,flags,script,run) {
  assert.match(volume,idPattern);
  assert.equal(docker("volume","inspect","-f",'{{index .Labels "io.ferrumcore.test"}}',volume),"postgres-linux");
  const id = docker("create",...flags,"--volume",volume+":/work","--cpus","2","--memory","5g",
    "--memory-swap","5g","-w","/work",rust,"sh","-ec",common+script);
  assert.match(id,idPattern);
  try {
    run(id);
    assert.equal(docker("inspect","-f","{{.State.ExitCode}}",id),"0","隔離 Linux 驗證失敗");
  } finally {
    docker("rm","-f",id);
  }
}

function prepare(root,volume,release) {
  const tar = archive(root,true);
  const profile = release ? "--release " : "";
  const server = release ? "CARGO_ENCODED_RUSTFLAGS=--cfg=ferrum_reload_measurement cargo build --release --target-dir target/session-measurement "
    : "cargo build --target-dir target/session-http ";
  const script = "tar -xf /inputs.tar; "+suite+profile+"--no-run; "+server+"--frozen -p ferrumcore-server --features auth,openapi,metrics";
  withClient(volume,["--network","none"],script,id=>{
    docker("cp",tar,id+":/inputs.tar");
    execFileSync("docker",["start","-a",id],options);
  });
}

function exercise(release) {
  const manifest = ["--manifest-path","tests/postgres/Cargo.toml"];
  for (const extra of [[],manifest]) execFileSync("cargo",["fetch","--locked",...extra],options);
  execFileSync("cargo",["build","--frozen",...manifest,"--target-dir","target/pg-suite","--example","auth_e2e"],options);
  const root = fs.mkdtempSync(path.join(os.tmpdir(),"ferrum-postgres-"));
  try {
    const volume = docker("volume","create","--label",label+"=postgres-linux");
    assert.match(volume,idPattern);
    try {
      prepare(root,volume,release);
      const binary = path.resolve("target/pg-suite/debug/examples/auth_e2e"+(process.platform==="win32"?".exe":""));
      execFileSync(binary,[release ? "--auth-linux" : "--postgres-linux"],
        {...options,timeout:6000000,env:{...process.env,DRILL_VOLUME:volume}});
    } finally {
      docker("volume","rm",volume);
    }
  } finally {
    fs.rmSync(root,{recursive:true,force:true});
  }
}

function credentials(directory) {
  assert.match(path.basename(directory),/^ferrum-sandbox-[0-9]+$/);
  assert.ok(fs.lstatSync(directory).isDirectory());
  const files = ["ca.crt","fixture.pass","migrator.pass","service.pass"];
  for (const name of files) {
    const file = fs.lstatSync(path.join(directory,name));
    assert.ok(file.isFile() && file.size > 0 && file.size <= 8192);
  }
  const tar = spawnSync("tar",["-cf","-",...files],{cwd:directory,windowsHide:true,timeout:10000,maxBuffer:65536});
  if (tar.status!==0 || !tar.stdout.length) throw new Error("隔離測試憑證封裝失敗");
  return tar.stdout;
}

function verifyOutput(lines,version,release) {
  assert.ok(!lines.some(line=>/^(error(?:\[.*?\])?:|info: (?:syncing channel|downloading \d+ component))/.test(line)), "隔離驗證出現工具錯誤或工具鏈下載");
  const required = ["pool_reuse","destination","auth"];
  if (version==="180007") required.push("session_http","upgrade","concurrent","history","interrupted",
    "non_transactional","rollback","contention","capacity","permissions","untrusted","deadlock","serialization","commit","schema");
  const results = lines.filter(line=>line.includes("通過 PostgreSQL ")).sort();
  const expected = required.map(name=>"通過 PostgreSQL "+versions.get(version)+" "+name);
  for (const size of [0,64]) expected.push("通過 PostgreSQL "+version+" 同一連線三次重借，快取 "+size);
  assert.deepEqual(results,expected.sort());
  assert.ok(destinationEvidence(lines,version),"受控撥號證據不完整");
  assert.equal(lines.filter(line=>/^test result: ok\. 1 passed; 0 failed; 0 ignored;/.test(line)).length,1);
  if (version==="180007") assert.ok(recovery(lines),"實庫就緒轉換證據不完整");
  if (version==="180007") assert.ok(mutationLimits(lines),"撤銷測試的限流證據不完整");
  if (version==="180007") assert.ok(schemaEvidence(lines),"結構與離線查詢比對證據不完整");
  if (release) {
    assert.ok(benchmark(lines).ok && measured(lines,"linux").ok,"認證量測證據不完整");
    assert.ok(guest(lines),"容器資源讀數不完整");
  }
}

function runSuite(id,version,release) {
  const input = credentials(process.env.DRILL_DIRECTORY);
  let result;
  try {
    result = spawnSync("docker",["start","-ai",id],{...options,input,stdio:"pipe",encoding:"utf8",maxBuffer:4194304});
  } finally {
    input.fill(0);
  }
  const output = [result.stdout,result.stderr].join("\n");
  process.stdout.write(output);
  assert.equal(result.status,0,"Linux PostgreSQL 測試程序失敗");
  verifyOutput(output.split(/\r?\n/),version,release);
}

function client(release) {
  const {DRILL_VOLUME:volume,DRILL_POSTGRES_ID:pg,DRILL_VERSION:version} = process.env;
  assert.match(pg,idPattern);
  assert.ok(versions.has(version) && (!release || version==="180007"));
  const image = docker("inspect","-f","{{.Config.Image}}",pg);
  assert.ok(image.includes("postgres:"+versions.get(version)+"@sha256:"),"非預期的隔離測試映像");
  const flags = ["-i","--network","container:"+pg,"--tmpfs","/run/keys:rw,noexec,nosuid,nodev,size=16m,mode=0700"];
  const local = version==="180007" ? "" : "export FERRUM_TEST_COMPAT_VERSION="+version+"; ";
  const name = version==="180007" ? "postgres_18_contracts" : "isolated_pool_and_auth_contracts";
  const script = "export FERRUM_TEST_DIRECTORY=/run/keys/ferrum-sandbox-pg FERRUM_TEST_OWNER=fixture_container FERRUM_TEST_PORT=5432; " +
    'mkdir -m700 "$FERRUM_TEST_DIRECTORY"; tar -xf - -C "$FERRUM_TEST_DIRECTORY"; chmod 600 "$FERRUM_TEST_DIRECTORY"/*; '+
    "uname -srmo; rustc -Vv; cat /sys/fs/cgroup/cpu.max /sys/fs/cgroup/memory.max; "+
    local+suite+(release ? "--release " : "")+name+" -- --exact --nocapture; "+
    "cat /sys/fs/cgroup/cpu.stat /sys/fs/cgroup/memory.peak; "+
    (release ? 'echo measurement-linux "$(uname -m)" "$(uname -r)" $(cat /sys/fs/cgroup/cpu.max) $(cat /sys/fs/cgroup/memory.max) '+
     "$(awk '/^usage_usec / {print $2}' /sys/fs/cgroup/cpu.stat) $(cat /sys/fs/cgroup/memory.peak) "+
     "$(sha256sum target/session-measurement/release/ferrumcore-server | cut -d' ' -f1)" : "");
  console.log("隔離用戶端",rust,"PostgreSQL",image,release ? "Release" : "Debug");
  withClient(volume,flags,script,id=>runSuite(id,version,release));
}

if (require.main===module) {
  const mode = process.argv[2];
  assert.ok(process.argv.length===3 && ["--auth","--contracts","--client-auth","--client-contracts"].includes(mode));
  if (mode.startsWith("--client-")) client(mode==="--client-auth");
  else exercise(mode==="--auth");
}

module.exports = {verifyOutput};
