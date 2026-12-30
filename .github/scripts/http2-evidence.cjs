const http=require("node:http"),h2=require("node:http2"),net=require("node:net");
const assert=require("node:assert/strict");
const {spawn}=require("node:child_process");
const {once}=require("node:events");
const fs=require("node:fs"),path=require("node:path"),os=require("node:os");
const {setTimeout:delay}=require("node:timers/promises");
const work=fs.mkdtempSync(path.join(os.tmpdir(),"fc-h2-"));
const binary=path.resolve("target/release/ferrumcore-server"+(process.platform==="win32"?".exe":""));
const body=JSON.stringify({name:"sample"}),route="/api/v1/greet";
const children=[],sessions=[];
const agent=new http.Agent({keepAlive:true,maxSockets:8});
async function port(){
  const socket=net.createServer().listen(0,"127.0.0.1");
  await once(socket,"listening");
  const value=socket.address().port;
  socket.close();await once(socket,"close");
  return value;
}
async function launch(name,enabled,bind="127.0.0.1",trusted="127.0.0.1/32",capacity=8,jwtDir=null){
  const config=`version=1
[runtime]
max_in_flight=${capacity}
[http]
bind='${bind}'
trusted_proxies=['${trusted}']
[modules.http2]
enabled=${enabled}
[modules.example]
enabled=true
${jwtDir?"[modules.jwt]\nenabled=true\ngeneration=1":""}
`;
  return start(name,config,{SystemRoot:process.env.SystemRoot,FERRUM_JWT_DIRECTORY:jwtDir??undefined});
}
async function start(name,config,env){
  const cwd=path.join(work,name),p=await port();
  fs.mkdirSync(path.join(cwd,"config"),{recursive:true});
  fs.writeFileSync(path.join(cwd,"config/default.toml"),config);
  const child=spawn(binary,["--port",String(p)],{cwd,env,windowsHide:true,stdio:["ignore","ignore","pipe"]});
  children.push(child);
  let ready=false;
  require("node:readline").createInterface({input:child.stderr}).on("line",line=>{
    if(line.includes("server.ready"))ready=true;
    if(line.includes("server.failed"))console.error(line.match(/server\.[a-z_]+/g));
  });
  const deadline=performance.now()+10000;
  while(!ready){
    assert.equal(child.exitCode,null);
    assert.ok(performance.now()<deadline);
    await delay(25);
  }
  return p;
}
async function session(p){
  const s=h2.connect("http://127.0.0.1:"+p);
  sessions.push(s);
  const [settings]=await once(s,"remoteSettings",{signal:AbortSignal.timeout(3000)});
  resourceLimits(settings);
  return s;
}
function resourceLimits(settings){
  assert.equal(settings.maxConcurrentStreams,8);
  assert.equal(settings.initialWindowSize,16384);
  assert.equal(settings.maxHeaderListSize,16384);
  assert.equal(settings.maxFrameSize,16384);
  assert.equal(settings.headerTableSize,4096);
}
function h1(p,ip){
  return new Promise((resolve,reject)=>{
    const req=http.request({host:"127.0.0.1",port:p,method:"POST",path:route,agent,headers:{
      host:"localhost","content-type":"application/json","content-length":Buffer.byteLength(body),"x-forwarded-for":ip},
      signal:AbortSignal.timeout(5000)},res=>{
      let text="";
      res.setEncoding("utf8");
      res.on("data",part=>text+=part);
      res.on("end",()=>resolve({status:res.statusCode,headers:res.headers,text}));
      res.on("error",reject);
    });
    req.on("error",reject);
    req.end(body);
  });
}
function request(s,ip,extra={},payload=body){
  return new Promise((resolve,reject)=>{
    const req=s.request({":method":"POST",":authority":"localhost",":path":route,
      "content-type":"application/json","x-forwarded-for":ip,...extra},{endStream:false,signal:AbortSignal.timeout(5000)});
    let headers,text="";
    req.setEncoding("utf8");
    req.on("error",reject);
    req.on("response",h=>headers=h);
    req.on("data",part=>text+=part);
    req.on("end",()=>resolve({headers,text,status:headers?.[":status"]}));
    req.end(payload);
  });
}
function check(response,expected){
  assert.equal(response.status,expected);
  assert.equal(response.headers["cache-control"],"no-store");
  assert.equal(response.headers["x-frame-options"],"DENY");
  assert.equal(response.headers.server,undefined);
  if(expected===200)assert.ok(JSON.parse(response.text).message.includes("sample"));
  else {
    assert.match(response.headers["content-type"],/^application\/problem\+json/);
    assert.ok(JSON.parse(response.text).trace_id);
  }
}
// Reuse clients within the /24 creation budget. Each sends at most 15 requests per run.
function sampleClient(index){
  return "198.51.100."+(1+index%16);
}
async function bench(one,two){
  const times=[[],[]];
  for(let i=0;i<210;i++){
    const ip=sampleClient(i);
    for(const mode of i%2?[0,1]:[1,0]){
      const start=performance.now();
      const result=await (mode?request(two,ip):h1(one,ip));
      const elapsed=performance.now()-start;
      check(result,200);
      if(i>=10) times[mode].push(elapsed);
    }
  }
  for(const [index,rows] of times.entries()){
    rows.sort((a,b)=>a-b);
    console.log("HTTP",index?"2":"1.1","n=200 ms p50",rows[99].toFixed(3),"p95",rows[189].toFixed(3),"p99",rows[197].toFixed(3));
  }
}
function usage(child){
  const file="/proc/"+child.pid+"/";
  const status=fs.readFileSync(file+"status","utf8");
  const fields=fs.readFileSync(file+"stat","utf8").split(") ")[1].split(" ");
  return {ticks:Number(fields[11])+Number(fields[12]),peakKiB:Number(status.match(/VmHWM:\s+(\d+)/)[1])};
}
async function concurrent(){
  const one=await launch("parallel-one",false),two=await session(await launch("parallel-two",true));
  const samples=[[],[]],duration=[0,0];
  for(let batch=0;batch<30;batch++){
    for(const mode of batch%2?[1,0]:[0,1]){
      const start=performance.now();
      const responses=await Promise.all(Array.from({length:8},async(_,i)=>{
        const ip=sampleClient(8*batch+i);
        const sent=performance.now();
        const result=await (mode?request(two,ip):h1(one,ip));
        if(batch>=5)samples[mode].push(performance.now()-sent);
        return result;
      }));
      if(batch>=5)duration[mode]+=performance.now()-start;
      for(const reply of responses)check(reply,200);
    }
  }
  for(const [i,rows] of samples.entries()){
    assert.equal(rows.length,200);
    rows.sort((a,b)=>a-b);
    console.log("HTTP",i?"2":"1.1","parallel=8 n=200 ms p50",rows[99].toFixed(3),"p95",rows[189].toFixed(3),
      "p99",rows[197].toFixed(3),"active_rps",Math.round(200000/duration[i]));
  }
}
async function expectClose(port,frame){
  const socket=net.connect(port,"127.0.0.1");
  const closed=new Promise((resolve,reject)=>{
    socket.on("error",err=>{if(err.code!=="ECONNRESET")reject(err);});
    socket.on("close",resolve);
    socket.setTimeout(3000,()=>socket.destroy(Error("未中止連線")));
  });
  await once(socket,"connect");
  socket.resume();
  socket.write(Buffer.concat([Buffer.from("PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"),Buffer.from(frame,"hex")]));
  await closed;
}

async function busy(s) {
  const end=performance.now()+1600;
  let attempt=0;
  do {
    const observed=await request(s,"198.18.0."+(++attempt));
    if(observed.status===503){
      check(observed,503);
      return;
    }
    check(observed,200);
  }while(performance.now()<end&&attempt<128);
  throw Error("伺服器尚未確認全域容量用盡");
}

const ping=s=>new Promise((resolve,reject)=>s.ping(err=>err?reject(err):resolve()));
function hold(s) {
  const req=s.request({":path":route,":authority":"localhost",":method":"POST","content-type":"application/json"},
    {endStream:false,signal:AbortSignal.timeout(5000)});
  return new Promise((resolve,reject)=>req.write("{",err=>err?reject(err):resolve(req)));
}

async function activeShutdown(child,s,other) {
  const active=await hold(s);
  let headers,text="";
  active.setEncoding("utf8");
  active.on("response",value=>{headers=value;});
  active.on("data",value=>{text+=value;});
  const result=once(active,"end",{signal:AbortSignal.timeout(5000)});
  await busy(other);
  const goaway=once(s,"goaway",{signal:AbortSignal.timeout(5000)});
  const idle=once(other,"goaway",{signal:AbortSignal.timeout(5000)});
  const exit=once(child,"exit",{signal:AbortSignal.timeout(12000)});
  assert.ok(child.kill("SIGTERM"));
  const [[code,last],[idleCode]]=await Promise.all([goaway,idle]);
  assert.equal(code,0);
  assert.equal(idleCode,0);
  assert.ok(last>=active.id);
  active.end(body.slice(1));
  await result;
  check({headers,text,status:headers?.[":status"]},200);
  s.close();other.close();
  assert.deepEqual(await exit,[0,null]);
  console.log("PASS GOAWAY idle=0 live=200 SIGTERM exit=0");
}

async function connections(){
  const p=await launch("connections",true);
  const held=await Promise.all(Array.from({length:32},()=>session(p)));
  const next=h2.connect("http://127.0.0.1:"+p);
  sessions.push(next);
  let admitted=false;
  const ack=once(next,"remoteSettings",{signal:AbortSignal.timeout(3000)}).then(([settings])=>{
    admitted=true;
    resourceLimits(settings);
  });
  await once(next,"connect",{signal:AbortSignal.timeout(2000)});
  await Promise.all(held.map(ping));
  assert.equal(admitted,false);
  const first=held.shift();
  const closed=once(first,"close",{signal:AbortSignal.timeout(3000)});
  first.close();
  await Promise.all([closed,ack]);
  check(await request(next,"192.0.2.45"),200);
  for(const s of [...held,next]) s.close();
  console.log("PASS 33rd connection waits behind 32 active connections and resumes on release");
}

function frame(type,flags,id,bytes){
  const head=Buffer.alloc(9);
  head.writeUIntBE(bytes.length,0,3);
  head.writeUInt8(type,3);
  head.writeUInt8(flags,4);
  head.writeUInt32BE(id,5);
  return Buffer.concat([head,bytes]);
}
function partial(id,withData=true){
  const literal=s=>Buffer.concat([Buffer.from([s.length]),Buffer.from(s)]);
  const headers=Buffer.concat([Buffer.from([0x83,0x86,1]),literal("localhost"),Buffer.from([4]),literal(route),
    Buffer.from([0]),literal("content-type"),literal("application/json")]);
  return withData?Buffer.concat([frame(1,4,id,headers),frame(0,0,id,Buffer.from("{"))]):frame(1,4,id,headers);
}
async function* frames(socket) {
  let pending=Buffer.alloc(0),count=0;
  for await (const data of socket){
    pending=Buffer.concat([pending,data]);
    assert.ok(pending.length<=65536);
    while(pending.length>=9){
      const size=pending.readUIntBE(0,3);
      assert.ok(size<=16384);
      if(pending.length<size+9)break;
      assert.ok(++count<=32);
      const current={type:pending[3],flags:pending[4],id:pending.readUInt32BE(5),data:pending.subarray(9,9+size)};
      pending=pending.subarray(9+size);
      yield current;
    }
  }
}
async function ninth(){
  const p=await launch("streams",true),other=await session(p);
  const raw=net.connect(p,"127.0.0.1");
  const limit=setTimeout(()=>raw.destroy(Error("多工驗證逾時")),4600);
  const reset=id=>frame(3,0,id,Buffer.from([0,0,0,8]));
  try{
    await once(raw,"connect");
    raw.write(Buffer.concat([Buffer.from("PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"),frame(4,0,0,Buffer.alloc(0))]));
    const inbound=frames(raw);
    const read=async()=>{
      const {value,done}=await inbound.next();
      assert.equal(done,false);
      return value;
    };
    const ordered=async()=>{
      const marker=Buffer.from("ordered!");
      raw.write(frame(6,0,0,marker));
      assert.deepEqual(await read(),{type:6,flags:1,id:0,data:marker});
    };
    const initial=await read();
    assert.equal(initial.type,4);assert.equal(initial.flags,0);
    raw.write(frame(4,1,0,Buffer.alloc(0)));
    const ack=await read();
    assert.equal(ack.type,4);assert.equal(ack.flags,1);
    for(let id=1;id<=15;id+=2) raw.write(partial(id));
    await ordered();
    await busy(other);
    raw.write(partial(17,false));
    const refusal=await read();
    assert.deepEqual([refusal.type,refusal.id,refusal.data.length,refusal.data.readUInt32BE(0)],[3,17,4,7]);
    raw.write(reset(1));
    await ordered();
    check(await request(other,"192.0.2.47"),200);
    raw.write(partial(19));
    await ordered();
    await busy(other);
    for(const id of [3,5,7,9,11,13,15,19]) raw.write(reset(id));
    await ordered();
    check(await request(other,"192.0.2.48"),200);
    console.log("PASS 8 admitted streams, 9th REFUSED_STREAM, reset and re-admission confirmed");
  }finally{clearTimeout(limit);raw.destroy();other.close();}
}
async function constraints(){
  const p=await launch("limits",true,undefined,undefined,1),s=await session(p),other=await session(p);
  const child=children.at(-1);
  await expectClose(p,"000000040000000000004001000000000001");
  const refused=await launch("untrusted",true,undefined,"192.0.2.1/32");
  await expectClose(refused,"000000040000000000");
  console.log("PASS oversized_frame=closed untrusted_peer=closed");
  const ip="192.0.2.42";
  check(await request(s,ip,Object.fromEntries(Array.from({length:65},(_,i)=>["x-test-"+i,"1"]))),400);
  check(await request(s,ip,{},"a".repeat(16385)),413);
  const held=await hold(s);
  await ping(s);
  await busy(other);
  check(await request(other,ip),503);
  const cancelled=once(held,"close",{signal:AbortSignal.timeout(3000)});
  held.close(h2.constants.NGHTTP2_CANCEL);
  await cancelled;
  check(await request(s,ip),200);
  console.log("PASS header=400 body=413 admission=503 cancellation=200");
  if(process.platform==="linux")await activeShutdown(child,s,other);
  else console.log("SIGTERM 驗收使用 Linux，Windows 以記憶體連線驗證活躍 GOAWAY 排空");
  await ninth();
  await connections();
}
async function exercise(){
  const one=await launch("one",false),p=await launch("two",true),two=await session(p);
  const ip="192.0.2.7";
  check(await request(two,ip,{":authority":"wrong.invalid"}),400);
  check(await request(two,ip,{origin:"https://wrong.invalid"}),403);
  check(await request(two,ip,{},"{"),400);
  const result=await request(two,ip,{"x-forwarded-proto":"https"});
  check(result,200);
  assert.ok(result.headers["strict-transport-security"]);
  const start=process.platform==="linux"?children.map(usage):[];
  await bench(one,two);
  for(const [i,before] of start.entries()){
    const after=usage(children[i]);
    console.log("HTTP",i?"2":"1.1","peakKiB",after.peakKiB,"CPU ticks",after.ticks-before.ticks);
  }
  const statuses=[];
  for(let i=0;i<8;i++){
    const replies=await Promise.all(Array.from({length:8},()=>request(two,ip)));
    for(const r of replies){check(r,r.status===429?429:200);statuses.push(r.status);}
  }
  assert.ok(statuses.includes(429) && statuses.includes(200));
  console.log("PASS streams=8 shared_429="+statuses.filter(status=>status===429).length);
  await constraints();
  await concurrent();
}
async function cleanup(){
  agent.destroy();
  for(const s of sessions)s.destroy();
  await Promise.all(children.map(async child=>{
    if(child.exitCode===null && child.signalCode===null){
      const exit=once(child,"exit");
      child.kill();await exit;
    }
  }));
  fs.rmSync(work,{recursive:true,force:true});
}
if(require.main===module)exercise().catch(error=>{console.error(error);process.exitCode=1;}).finally(cleanup);
async function measured(name,http2) {
  const port=await launch(name,http2),child=children.at(-1);
  const link=http2?await session(port):null;
  const send=ip=>http2?request(link,ip):h1(port,ip);
  async function stop(){
    if(link)link.destroy();
    else agent.destroy();
    assert.equal(child.exitCode,null);
    assert.equal(child.signalCode,null);
    const exit=once(child,"exit",{signal:AbortSignal.timeout(12000)});
    assert.ok(child.kill("SIGTERM"));
    const [status,signal]=await exit;
    if(process.platform==="linux")assert.equal(status,0);
    else assert.ok(status===0 || signal==="SIGTERM");
  }
  return {send,child,stop};
}
module.exports={sampleClient,launch,start,session,request,check,cleanup,route,body,work,measured,binary};
