"use strict";
const fs=require("node:fs"),path=require("node:path"),assert=require("node:assert/strict");
const {execFileSync}=require("node:child_process");

function unsigned(text) {
  assert.ok(typeof text==="string" && /^[0-9]+$/.test(text));
  const value=Number(text);
  assert.ok(Number.isSafeInteger(value));
  return value;
}

function reading(user,kernel,frequency,peak) {
  assert.ok(frequency>0 && Number.isSafeInteger(peak) && peak>0);
  return {user,kernel,frequency,peak};
}

function windows(text) {
  const lines=text.replace(/\r?\n$/,"").split(/\r?\n/);
  assert.equal(lines.length,3);
  const [user,kernel,peak]=lines.map(unsigned);
  return reading(user,kernel,10000000,peak);
}

function linux(stat,status,frequency) {
  const boundary=stat.lastIndexOf(") ");
  assert.ok(boundary>0);
  const fields=stat.slice(boundary+2).split(" ");
  const peak=/^VmHWM:[ \t]+(\d+) kB$/m.exec(status);
  assert.ok(peak);
  return reading(unsigned(fields[11]),unsigned(fields[12]),unsigned(frequency.trimEnd()),unsigned(peak[1])*1024);
}

function snapshot(child){
  assert.ok(Number.isSafeInteger(child.pid) && child.pid>0);
  assert.equal(child.exitCode,null);
  if(process.platform==="win32"){
    const root=process.env.SystemRoot;
    assert.ok(path.isAbsolute(root));
    const system=path.join(root,"System32");
    const shell=path.join(system,"WindowsPowerShell","v1.0","powershell.exe");
    const command="$ErrorActionPreference='Stop'; $PSModuleAutoLoadingPreference='None'; "+
      "$p=[Diagnostics.Process]::GetProcessById("+child.pid+"); $p.UserProcessorTime.Ticks; $p.PrivilegedProcessorTime.Ticks; $p.PeakWorkingSet64";
    const text=execFileSync(shell,["-NoLogo","-NoProfile","-NonInteractive","-Command",command],{
      env:{SystemRoot:root,windir:root,Path:system},encoding:"utf8",windowsHide:true,timeout:15000,maxBuffer:512});
    return windows(text);
  }
  assert.equal(process.platform,"linux");
  const read=file=>fs.readFileSync("/proc/"+child.pid+"/"+file,"utf8");
  const hz=execFileSync("getconf",["CLK_TCK"],{encoding:"utf8",env:{PATH:process.env.PATH},timeout:3000,maxBuffer:128});
  return linux(read("stat"),read("status"),hz);
}

function difference(before,after) {
  for(const key of ["user","kernel","frequency","peak"]) {
    const left=before[key],right=after[key];
    const min=key==="peak"||key==="frequency"?1:0;
    assert.ok([left,right].every(n=>Number.isSafeInteger(n) && n>=min));
    if(right<left || (key==="frequency"&&right!==left)){
      const failure=new Error("資源讀數不連續");
      failure.counters={key,left,right};
      throw failure;
    }
  }
  const user=1000*(after.user-before.user)/before.frequency;
  const kernel=1000*(after.kernel-before.kernel)/before.frequency;
  return {user,kernel,peak:after.peak,frequency:before.frequency};
}

function summary(before,after,samples) {
  assert.equal(samples.length,200);
  assert.ok(samples.every(t=>Number.isFinite(t) && t>=0));
  const ms=samples.reduce((sum,t)=>sum+t,0);
  assert.ok(Number.isFinite(ms) && ms>0);
  const {user,kernel}=difference(before,after);
  return "validated=200 errors=0 active_rps="+(samples.length*1000/ms).toFixed(2)+
    " cpu_ms_including_10_warmups="+(user+kernel).toFixed(3)+" peak_bytes="+after.peak+
    " user_ms="+user.toFixed(3)+" kernel_ms="+kernel.toFixed(3)+" ticks_per_second="+before.frequency;
}

function measured(before,after,samples,elapsed){
  assert.equal(samples.length,200);
  assert.ok(samples.every(n=>Number.isSafeInteger(n)&&n>0));
  const active=samples.reduce((a,b)=>a+b,0);
  assert.ok(Number.isSafeInteger(elapsed)&&elapsed>=active);
  return {n:samples.length,samples_ns:samples,elapsed_ns:elapsed,active_rps:samples.length*1e9/active,
    wall_rps:samples.length*1e9/elapsed,errors:0,cpu_includes_warmups:10,before,after,cpu:difference(before,after)};
}

function capture(child,file,features){
  const hash=()=>require("node:crypto").createHash("sha256").update(fs.readFileSync(file)).digest("hex");
  const binary=hash(),before=snapshot(child),start=process.hrtime.bigint();
  return (name,samples,elapsed)=>{
    const after=snapshot(child),cpu_window_ns=Number(process.hrtime.bigint()-start);
    assert.equal(binary,hash());
    assert.ok(cpu_window_ns>=elapsed);
    const data=measured(before,after,samples,elapsed);
    console.log("AUTH-SAMPLES",JSON.stringify({name,profile:"release",binary,features,cpu_window_ns,...data}));
    return summary(before,after,samples.map(t=>t/1e6));
  };
}

module.exports=function meter(child){
  const before=snapshot(child);
  return samples=>summary(before,snapshot(child),samples);
};
module.exports.measured=measured;
module.exports.capture=capture;
module.exports.windows=windows;
module.exports.linux=linux;
module.exports.summary=summary;
module.exports.snapshot=snapshot;
module.exports.difference=difference;
