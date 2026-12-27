const os=require("node:os"),fs=require("node:fs"),{execFileSync}=require("node:child_process");
const run=(cmd,...args)=>execFileSync(cmd,args,{encoding:"utf8"}).trim();
const version=run("rustc","-Vv");
require("node:assert/strict").match(version,/^rustc 1\.100\.1 /);
const read=name=>fs.existsSync(name)?fs.readFileSync(name,"utf8").trim():null;
console.log(JSON.stringify({
  platform:os.platform(),release:os.release(),arch:os.arch(),cpu:os.cpus()[0]?.model,
  logical:os.cpus().length,parallelism:os.availableParallelism(),memory_bytes:os.totalmem(),
  cgroup_cpu:read("/sys/fs/cgroup/cpu.max"),cgroup_memory:read("/sys/fs/cgroup/memory.max"),
  rustc:version,cargo:run("cargo","-V"),node:process.version,head:run("git","rev-parse","HEAD"),
  dirty:run("git","status","--porcelain").length!==0
},null,2));
