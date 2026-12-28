"use strict";
const net=require("node:net"),assert=require("node:assert/strict");
const {once}=require("node:events");
const expected=Buffer.from("00001e040000000000000100001000000300000008000400004000000500004000000600004000","hex");
const preface=Buffer.concat([Buffer.from("PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"),Buffer.from("000000040000000000","hex")]);

async function compare(host){
  const server=net.createServer({allowHalfOpen:true});
  server.listen(0,host);
  await once(server,"listening");
  const accepted=once(server,"connection",{signal:AbortSignal.timeout(5000)});
  const client=net.connect({port:server.address().port,host,allowHalfOpen:true});
  const outbound=[],inbound=[];
  let peer;
  const stop=setTimeout(()=>{client.destroy();peer?.destroy();},5000);
  try{
    const connected=once(client,"connect");
    [[peer]]=await Promise.all([accepted,connected]);
    const capture=(socket,parts,reply)=>new Promise(resolve=>{
      let length=0;
      socket.on("data",bytes=>{
        length+=bytes.length;
        if(length>4096){socket.destroy();return;}
        parts.push(bytes);
        if(reply&&!socket.writableEnded&&length>=expected.length)socket.end();
      });
      socket.once("end",()=>{if(!socket.writableEnded) socket.end();});
      socket.once("error",error=>console.error(host,error.code));
      socket.once("close",error=>resolve(!error&&socket.readableEnded&&length<=4096));
    });
    const both=Promise.all([capture(client,outbound,true),capture(peer,inbound,false)]);
    peer.write(expected);
    client.write(preface);
    const ended=await both;
    const actual=Buffer.concat(outbound),request=Buffer.concat(inbound);
    console.log(host,"sent",expected.toString("hex"),"received",actual.toString("hex"),
      "request",request.toString("hex"),"eof",ended);
    return ended.every(Boolean)&&actual.equals(expected)&&request.equals(preface);
  }finally{
    clearTimeout(stop);
    client.destroy();
    peer?.destroy();
    server.close();
  }
}
Promise.all(["::1","127.0.0.1"].map(compare)).then(results=>assert.deepEqual(results,[true,true]))
  .catch(error=>{console.error(error);process.exitCode=1;});
