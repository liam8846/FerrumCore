const {generateKeyPairSync,sign,randomUUID}=require("node:crypto");
const {execFileSync}=require("node:child_process");
const fs=require("node:fs"),os=require("node:os"),path=require("node:path");
const key=()=>generateKeyPairSync("ed25519");
const first=key(),second=key();
const x=pair=>pair.publicKey.export({format:"jwk"}).x;
const old={kid:"first",x:x(first)},current={kid:"second",x:x(second)};
const issuer="https://fixture.invalid",audience="api";
const now=Math.floor(Date.now()/1000);
const claims={iss:issuer,aud:audience,iat:now,nbf:now,exp:now+180,scope:"orders.read",sub:"caller",jti:randomUUID()};
const header={alg:"EdDSA",typ:"at+jwt",kid:old.kid};
const encode=value=>Buffer.from(typeof value==="string"?value:JSON.stringify(value)).toString("base64url");
function token(h=header,c=claims,pair=first) {
  const signed=encode(h)+"."+encode(c);
  return signed+"."+sign(null,Buffer.from(signed),pair.privateKey).toString("base64url");
}
const valid=token();
const corpus=[valid,token({...header,kid:current.kid},claims,second),
  token(["EdDSA","at+jwt","first"]),token(header,Object.values(claims)),
  token(header,["iss","aud","sub","jti","iat","nbf","exp","scope"].map(field=>claims[field])),
  token(header,claims,second),valid+".x","x".repeat(4090),valid.slice(0,-2),
  token('{"kid":"first","kid":"first","alg":"EdDSA","typ":"at+jwt"}'),
  token(header,JSON.stringify(claims).replace("{",'{"sub":"caller",')),
  ...[{alg:"none"},{alg:"HS256"},{typ:"JWT"},{kid:"unknown"},{kid:"../../file"},
      {jku:issuer},{crit:[]},{jwk:old},{typ:null},{foo:null}].map(v=>token({...header,...v})),
  ...[{iss:"other"},{aud:"other"},{aud:[audience,"other"]},{sub:""},{sub:"a b"},{jti:"short"},
      {exp:now},{exp:now+301},{iat:now+1},{nbf:now+120},{exp:-1},{nbf:1.1},{scope:"*"},
      {scope:"orders.read orders.read"},{scope:Array.from({length:65},(_,i)=>"a"+i).join(" ")},
      {scope:"orders.write  orders.read"},{extension:1}].map(v=>token(header,{...claims,...v})),
  ...Object.keys(claims).map(field=>token(header,{...claims,[field]:undefined}))];
const root=fs.mkdtempSync(path.join(os.tmpdir(),"ferrum-jwt-"));
try {
  for(const [name,keys] of Object.entries({old:[old],new:[current],both:[old,current],bad:[old,old]}))
    fs.writeFileSync(path.join(root,name),JSON.stringify({issuer,audience,keys}),{mode:0o600});
  execFileSync(path.resolve("target/release/examples/jwt_check"+(process.platform==="win32"?".exe":"")),[root],
    {timeout:30000,input:corpus.join("\n"),stdio:["pipe","inherit","inherit"]});
} finally {
  fs.rmSync(root,{recursive:true,force:true});
}
