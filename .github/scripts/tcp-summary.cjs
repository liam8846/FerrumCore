const fs=require("node:fs"),assert=require("node:assert/strict");
const [head,...rows]=fs.readFileSync(process.argv[2],"utf8").trim().split(/\r?\n/);
assert.equal(head,"round,ip,h2,nonblocking,write_us,receive_us,field,identical,eof,response_hex,request_hex");
const expected="00001e040000000000000100001000000300000008000400004000000500004000000600004000";
const preface=Buffer.from("PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n").toString("hex")+"000000040000000000";
assert.equal(rows.length,64);
const groups=new Map();
for(const row of rows){
  const fields=row.split(",");
  assert.equal(fields.length,11);
  const [round,ip,h2,nonblocking,write,receive,field,identical,eof,response,request]=fields;
  assert.ok(["::1","127.0.0.1"].includes(ip));
  for(const label of [h2,nonblocking,identical,eof])assert.match(label,/^(true|false)$/);
  for(const value of [round,write,receive,field]){
    assert.match(value,/^(0|[1-9]\d*)$/);
    assert.ok(Number.isSafeInteger(Number(value)));
  }
  for(const bytes of [response,request])assert.match(bytes,/^(?:[0-9a-f]{2}){0,4608}$/);
  assert.ok(response.length>=78);
  assert.equal(Buffer.from(response,"hex").readUInt32BE(23),Number(field));
  const equal=eof==="true" && response===(h2==="true"?expected:"41".repeat(39)) &&
    request===(h2==="true"?preface:"41".repeat(33));
  assert.equal(identical,String(equal));
  assert.ok(Number(receive)>=Number(write));
  const name=[ip,h2,nonblocking].join("/");
  if(!groups.has(name))groups.set(name,{ip,h2,nonblocking,rounds:new Set(),writes:[],receives:[],fields:new Set(),mismatch:0,extra:0,incomplete:0});
  const group=groups.get(name);
  assert.ok(Number(round)<8 && !group.rounds.has(Number(round)));
  group.rounds.add(Number(round));
  group.writes.push(Number(write));
  group.receives.push(Number(receive));
  group.fields.add(Number(field));
  if(identical!=="true")group.mismatch++;
  if(response.length>78)group.extra++;
  if(eof!=="true")group.incomplete++;
}
assert.equal(groups.size,8);
function stats(values){
  values.sort((a,b)=>a-b);
  return {min:values[0],p50:values[3],max:values[7]};
}
let failed=false;
for(const group of groups.values()){
  assert.equal(group.rounds.size,8);
  const {ip,h2,nonblocking,fields,mismatch}=group;
  console.log(JSON.stringify({ip,h2,nonblocking,n:8,write_us:stats(group.writes),receive_us:stats(group.receives),
    fields:[...fields],mismatch,extra:group.extra,incomplete:group.incomplete}));
  if(mismatch!==0 || (h2==="true" && (fields.size!==1 || !fields.has(16384))))failed=true;
}
if(failed)process.exitCode=1;
