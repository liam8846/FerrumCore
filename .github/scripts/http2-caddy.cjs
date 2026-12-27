const {launch,request,check,cleanup,work}=require("./http2-evidence.cjs");
const {spawn}=require("node:child_process");
const {once}=require("node:events");
const {setTimeout:delay}=require("node:timers/promises");
const fs=require("node:fs"),h2=require("node:http2"),assert=require("node:assert/strict");
async function connect(child){
  const root=work+"/caddy/pki/authorities/local/root.crt";
  const deadline=performance.now()+15000;
  while(performance.now()<deadline){
    assert.equal(child.exitCode,null);
    if(fs.existsSync(root) && fs.existsSync(work+"/caddy/certificates/local/localhost/localhost.crt")){
      const s=h2.connect("https://127.0.0.1",{ca:fs.readFileSync(root),servername:"localhost"});
      try{
        await once(s,"connect",{signal:AbortSignal.timeout(3000)});
        assert.equal(s.socket.authorized,true);
        assert.equal(s.alpnProtocol,"h2");
        return s;
      } catch(error){
        s.destroy();
        if(error.code!=="ECONNREFUSED")throw error;
      }
    }
    await delay(25);
  }
  throw Error("Caddy 未就緒");
}
function fixture(){
  const {generateKeyPairSync,randomUUID,sign}=require("node:crypto");
  const {privateKey,publicKey}=generateKeyPairSync("ed25519");
  const issuer="https://fixture.invalid",audience="api",sub="proxy",jti=randomUUID(),kid="current";
  const now=Math.floor(Date.now()/1000),exp=now+240,scope="identity.read";
  const encode=value=>Buffer.from(JSON.stringify(value)).toString("base64url");
  const input=encode({alg:"EdDSA",typ:"at+jwt",kid})+"."+encode({iss:issuer,aud:audience,sub,jti,scope,iat:now,nbf:now,exp});
  const x=publicKey.export({format:"jwk"}).x;
  fs.writeFileSync(work+"/keys-1.json",JSON.stringify({issuer,audience,keys:[{kid,x}]}),{mode:0o600});
  function publish(entries){
    fs.writeFileSync(work+"/next",JSON.stringify({issuer,audience,entries}),{mode:0o600,flag:"wx"});
    fs.renameSync(work+"/next",work+"/active.json");
  }
  publish([{jti,sub,expires:exp,scopes:[scope]}]);
  return {authorization:"Bearer "+input+"."+sign(null,Buffer.from(input),privateKey).toString("base64url"),revoke:()=>publish([])};
}
async function run(){
  const {authorization,revoke}=fixture();
  const port=await launch("origin",true,undefined,undefined,8,work);
  const child=proxy(port);
  let s;
  try{
    s=await connect(child);
    await verify(s,authorization,revoke);
  }finally{
    s?.destroy();
    await close(child);
  }
}
function proxy(port){
  return spawn("/caddy",["run","--config","/Caddyfile","--adapter","caddyfile"],{
    env:{HOME:work,XDG_DATA_HOME:work,FERRUM_DOMAIN:"localhost",FERRUM_HEALTH_HOST:"localhost",
      FERRUM_UPSTREAM:"127.0.0.1:"+port,FERRUM_UPSTREAM_PROTOCOL:"h2c"},stdio:"ignore"});
}
async function verify(s,authorization,revoke){
    const ip="192.0.2.5";
    for(const path of ["/health/ready","/unknown"]){
      check(await request(s,ip,{":path":path}),404);
    }
    const ok=await request(s,ip);
    check(ok,200);
    assert.ok(ok.headers["strict-transport-security"]);
    check(await request(s,ip,{origin:"https://wrong.invalid"}),403);
    check(await request(s,ip,{},"{"),400);
    const headers={":method":"GET",":path":"/api/v1/jwt/me",authorization};
    const result=await request(s,ip,headers,"");
    assert.equal(result.status,200);
    assert.equal(JSON.parse(result.text).subject,"jwt.proxy");
    check(await request(s,ip,{...headers,cookie:"unrelated=value"},""),401);
    revoke();
    check(await request(s,ip,headers,""),401);
    console.log("PASS JWT h2 identity=200 mixed=401 revoked=401");
    console.log("PASS Caddy TLS ALPN=h2 upstream=h2c edge=404,200,403,400");
}
async function close(child){
    if(child.exitCode===null && child.signalCode===null){
      const exit=once(child,"exit",{signal:AbortSignal.timeout(10000)});
      child.kill();await exit;
    }
}
module.exports={proxy,connect,close,fixture};
if(require.main===module)run().catch(error=>{console.error(error);process.exitCode=1;}).finally(cleanup);
