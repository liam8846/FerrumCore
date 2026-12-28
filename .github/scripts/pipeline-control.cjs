const net=require("node:net"),assert=require("node:assert/strict");
const {once}=require("node:events");
const first="POST /api/v1/absent HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}";
const next="GET /health/ready HTTP/1.1\r\nHost: localhost\r\n\r\n";
const body=JSON.stringify({code:"http.not_found"});
const problem="HTTP/1.1 404 Not Found\r\nContent-Type: application/problem+json\r\nContent-Length: "+body.length+"\r\n\r\n"+body;
const ready="HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
async function test(host,pipeline){
  let responses=0;
  const server=net.createServer(socket=>{
    let input="";
    socket.setTimeout(4000,()=>socket.destroy());
    socket.on("error",err=>console.error("server",err.code));
    socket.on("data",bytes=>{
      input+=bytes.toString("ascii");
      if(input===first && !pipeline && responses===0){
        socket.write(problem);
        responses++;
      }
      if(input===first+next){
        socket.write(pipeline?problem+ready:ready);
        responses=2;
      }
    });
  }).listen(0,host);
  await once(server,"listening");
  const client=net.connect(server.address().port,host);
  let actual="";
  const start=performance.now();
  try{
    client.setTimeout(2000,()=>client.destroy(Error("timeout")));
    client.write(pipeline?first+next:first);
    for await(const bytes of client){
      actual+=bytes.toString("ascii");
      if(!pipeline && actual===problem)client.write(next);
      if(actual.length>=problem.length+ready.length)break;
    }
    return actual===problem+ready;
  }catch(error){
    console.error(error.code??error.message);
    return false;
  }finally{
    console.log({host,pipeline,responses,bytes:actual.length,expected:(problem+ready).length,
      status:actual.match(/HTTP\/1\.1 \d+/g),elapsed_ms:Math.round(performance.now()-start)});
    client.destroy();
    server.close();
  }
}
async function compare(){
  const outcomes=[];
  for(const host of ["127.0.0.1","::1"]){
    for(const pipeline of [false,true])outcomes.push(await test(host,pipeline));
  }
  assert.deepEqual(outcomes,[true,true,true,true]);
}
compare().catch(error=>{console.error(error.message);process.exitCode=1;});
