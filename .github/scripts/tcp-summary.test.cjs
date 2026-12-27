"use strict";
const {test}=require("node:test");
const {spawnSync}=require("node:child_process");
const fs=require("node:fs"),os=require("node:os"),path=require("node:path");
const assert=require("node:assert/strict");

function records(){
  const rows=[];
  for(const ip of ["127.0.0.1","::1"])for(const h2 of [true,false])for(const mode of [true,false]){
    for(let n=0;n<8;n++){
      const sent=h2?"00001e040000000000000100001000000300000008000400004000000500004000000600004000":"41".repeat(39);
      const data=h2?Buffer.from("PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n").toString("hex")+"000000040000000000":"41".repeat(33);
      rows.push([n,ip,h2,mode,1,2,h2?16384:1094795585,true,true,sent,data]);
    }
  }
  return rows;
}

function evaluate(mutator){
  const rows=records();
  mutator(rows);
  const header="round,ip,h2,nonblocking,write_us,receive_us,field,identical,eof,response_hex,request_hex";
  const work=fs.mkdtempSync(path.join(os.tmpdir(),"fc-tcp-evidence-"));
  const csv=path.join(work,"control.csv");
  try{
    fs.writeFileSync(csv,[header,...rows.map(row=>row.join(","))].join("\n"));
    const child=spawnSync(process.execPath,[path.join(__dirname,"tcp-summary.cjs"),csv],
      {encoding:"utf8",windowsHide:true,timeout:10000});
    assert.equal(child.error,undefined);
    assert.equal(child.signal,null);
    return child;
  }finally{
    fs.unlinkSync(csv);
    fs.rmdirSync(work);
  }
}

test("requires_both_directions_and_all_eight_groups",()=>{
  const good=evaluate(()=>{});
  assert.equal(good.status,0);
  assert.equal(good.stdout.trim().split("\n").length,8);
  for(const corrupt of [
    rows=>{rows[0][9]+="00";},
    rows=>{rows[0][10]+="00";},
    rows=>{rows[0][8]=false;},
    rows=>{rows[0][4]="2x";},
    rows=>{rows[1]=rows[0];},
    rows=>{rows.pop();}
  ])assert.equal(evaluate(corrupt).status,1);
});

test("rejects_trailing_frames_and_reverse_changes_even_with_the_original_window",()=>{
  for(const index of [9,10]){
    const failure=evaluate(rows=>{
      rows[0][index]+="00000408000000000000000001";
      rows[0][7]=false;
    });
    assert.equal(failure.status,1);
    const group=JSON.parse(failure.stdout.split("\n")[0]);
    assert.deepEqual(group.fields,[16384]);
    assert.equal(group.mismatch,1);
    assert.equal(group.extra,index===9?1:0);
  }
});
