"use strict";
const fs = require("node:fs");
const path = require("node:path");
const {execFileSync} = require("node:child_process");
const {createHash} = require("node:crypto");
const {setTimeout: delay} = require("node:timers/promises");
const prefix = "ferrum:quota:v3:";
const authority = prefix + "authority";
const quotas = ["source:a", "source:b", "login:a", "login:b"].map(s => prefix + s);
const processId = /^[0-9a-f]{40}$/;
const generation = /^[0-9a-f]{32}$/;
const credentials = /^[0-9a-f]{64}$/;
const fences = new WeakMap();
const safetyMs = 65000;

function requireState(valid, code) {
  if (!valid) throw new Error(code);
}

function validCredential(bytes) {
  return Buffer.isBuffer(bytes) && bytes.length===64 &&
    bytes.every(c=>(c>=48&&c<=57)||(c>=97&&c<=102));
}

function authorizedPath(name, socket) {
  requireState(process.platform === "linux" && path.isAbsolute(name) && path.resolve(name) === name, "路徑格式錯誤");
  const owner = Number(process.geteuid());
  const parents=[];
  for (let dir=path.dirname(name);dir!=="/";dir=path.dirname(dir)) parents.push(dir);
  parents.push("/");
  for (const dir of parents.reverse()) {
    const meta = fs.lstatSync(dir);
    requireState(meta.isDirectory() && [0,owner].includes(meta.uid) && !(meta.mode & 0o022), "上層目錄權限錯誤");
  }
  const meta = fs.lstatSync(name);
  requireState((socket ? meta.isSocket() : meta.isFile()) && meta.uid === owner && !(meta.mode & 0o077), "檔案權限錯誤");
  return name;
}

function secret(name) {
  const fd = fs.openSync(authorizedPath(name,false), fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW | fs.constants.O_NONBLOCK);
  const bytes = Buffer.alloc(67);
  try {
    const file = fs.fstatSync(fd);
    requireState(file.isFile() && !(file.mode & 0o077) && file.uid === process.geteuid() &&
      file.size >= 64 && file.size <= 66 && file.nlink === 1, "憑證檔錯誤");
    const length = fs.readSync(fd,bytes,0,bytes.length,0);
    requireState(file.size === length && validCredential(bytes.subarray(0,64)) &&
      ["", "\n", "\r\n"].includes(bytes.toString("utf8",64,length)), "憑證檔錯誤");
    return Buffer.from(bytes.subarray(0,64));
  } finally {
    bytes.fill(0);
    fs.closeSync(fd);
  }
}

function transport(executable, args, user, password) {
  requireState(/^[a-z0-9_]{1,48}$/.test(user) && validCredential(password), "管理憑證錯誤");
  return (...command) => {
    const line = command.map(value => {
      const text = String(value);
      requireState(/^[\x20-\x7e]*$/.test(text), "命令格式錯誤");
      return JSON.stringify(text);
    }).join(" ");
    const input = Buffer.concat([Buffer.from("AUTH " + user + " "),password,Buffer.from("\n" + line + "\n")]);
    let raw;
    try {
      raw = execFileSync(executable,args,{input, timeout:8000, maxBuffer:262144, windowsHide:true,
        stdio:["pipe","pipe","pipe"], encoding:"utf8"}).trim().replaceAll("\r\n","\n");
    } catch {
      throw new Error("管理操作結果未明");
    } finally {
      input.fill(0);
    }
    requireState(raw.startsWith('"OK"\n'),"管理認證失敗");
    const value = raw.slice(5);
    if (/^(error:")?(NOPERM|WRONGPASS)\b/.test(value)) return "DENIED";
    if (command[0] === "INFO" && value.startsWith("# ")) return value;
    try { return JSON.parse(value); } catch { throw new Error("管理回覆無法確認"); }
  };
}

function pairs(value) {
  requireState(Array.isArray(value) && value.length > 0 && value.length % 2 === 0, "管理鍵值結構無效");
  const result = Object.create(null);
  for (let i=0;i<value.length;i+=2) {
    requireState(typeof value[i] === "string" && !Object.hasOwn(result,value[i]),"管理欄位重複或無效");
    result[value[i]]=value[i+1];
  }
  return result;
}

function readInfo(run, section) {
  const data = run("INFO",section);
  requireState(typeof data === "string" && data.startsWith("# "), "無法確認節點");
  const fields = Object.create(null);
  for(const row of data.split("\n")) {
    const index = row.indexOf(":");
    if (!row || row.startsWith("# ")) continue;
    requireState(index>0 && !Object.hasOwn(fields,row.slice(0,index)), "節點欄位無效或重複");
    fields[row.slice(0,index)] = row.slice(index+1);
  }
  return fields;
}

function protectedRole(run,user) {
  const role=pairs(run("ACL","GETUSER",user));
  requireState(Array.isArray(role.flags) && role.flags.includes("on") && !role.flags.includes("nopass") &&
    Array.isArray(role.passwords) && role.passwords.length>0 &&
    role.passwords.every(value=>typeof value==="string" && credentials.test(value)), "管理角色或服務角色缺少受保護的憑證");
  return role.passwords;
}

function dedicated(run, expected, exclude) {
  const server = readInfo(run, "server");
  const replica = readInfo(run, "replication");
  const persistence = readInfo(run,"persistence");
  const conf = pairs(run("CONFIG","GET","port","tls-port","aclfile","appendonly","save","maxmemory","maxmemory-policy"));
  requireState(processId.test(expected) && server.run_id === expected && server.redis_mode === "standalone" &&
    server.config_file === "" && /^8\./.test(server.redis_version), "程序或組態來源不符");
  requireState(replica.role === "master" && replica.connected_slaves === "0", "僅能使用專屬單主");
  requireState(conf.port === "0" && Number(conf["tls-port"]) > 0 && conf.aclfile === "" &&
    conf.save === "" && conf.appendonly === "no" && persistence.aof_enabled === "0" &&
    persistence.rdb_bgsave_in_progress === "0", "須禁用明文、資料與 ACL 持久化");
  requireState(conf["maxmemory-policy"] === "noeviction" && Number(conf.maxmemory) >= 33554432, "記憶體或驅逐政策不符");
  requireState(pairs(run("ACL","GETUSER","default")).flags.includes("off"),"預設角色必須關閉");
  const databases=Object.keys(readInfo(run,"keyspace"));
  requireState(databases.every(db=>db==="db0"),"僅允許專屬配額資料庫");
  requireState(!protectedRole(run,"ops").includes(exclude),"服務憑證必須獨立");
  return databases.length;
}

function initialState(run,runId,exclude) {
  const databases=dedicated(run,runId,exclude);
  const users=run("ACL","USERS").sort();
  requireState(databases===0 && run("DBSIZE") === 0 && users.length === 2 && users[0] === "default" && users[1] === "ops",
    "候選節點必須未佈建且無業務資料");
}

function acl(run,user) {
  const writable = ["~"+authority,...quotas.map(k=>"~"+k)].join(" ");
  const read = [authority,...quotas].map(k=>"%R~"+k).join(" ");
  const write = quotas.map(k=>"~"+k).join(" ");
  requireState(run("ACL","SETUSER",user,"reset","off","-@all","+ping","+acl|whoami","+time",
    "(+eval "+writable+")", "(+hlen +hget +hpexpiretime "+read+")",
    "(+hsetex "+write+")") === "OK", "建立隔離角色失敗");
  const allowed = (...args) => {
    const decision=run("ACL","DRYRUN",user,...args);
    if (decision==="OK") return true;
    requireState(typeof decision==="string" && decision.startsWith("User "+user+" has no permissions to "), "ACL 拒絕結果無法確認");
    return false;
  };
  const debit = key=>["HSETEX",key,"PXAT","9999999999999","FIELDS","1","x","1"];
  for(const cmd of [["PING"],["ACL","WHOAMI"],["TIME"],["HGET",authority,"generation"],
      ...quotas.flatMap(key=>[["HGET",key,"seed"],["HLEN",key],["HPEXPIRETIME",key,"FIELDS","1","seed"],
        debit(key)]),
      ["EVAL","return 1","3",authority,quotas[0],quotas[1]], ["EVAL","return 1","3",authority,quotas[2],quotas[3]]]) {
    requireState(allowed(...cmd),"角色缺少必要操作");
  }
  for(const cmd of [["INFO","server","all"],["INFO","server"],["CONFIG","GET","*"],
      ["CONFIG","SET","maxmemory-policy","noeviction"], ["ACL","USERS"],["ACL","SETUSER",user,"on"],
      ["ACL","DELUSER",user],["ACL","SAVE"],["DEL",authority],["HSET",authority,"generation","x"],
      debit(authority),debit(prefix+"unknown"),["HDEL",quotas[0],"seed"],
      ["HRANDFIELD",quotas[0],"1"],["HGET","other","x"],["FLUSHDB"],["SCRIPT","FLUSH"]]) {
    requireState(!allowed(...cmd),"角色可執行越權操作");
  }
}

function deploymentDigest({runId,epoch,password}) {
  requireState(generation.test(epoch) && validCredential(password), "世代或服務憑證無效");
  requireState(processId.test(runId) && !password.includes(runId) && !password.includes(epoch), "服務憑證必須獨立");
  return createHash("sha256").update(password).digest("hex");
}

function distinct(old,input) {
  requireState(!old.used.has(deploymentDigest(input)) && old.epoch!==input.epoch, "不得重用舊主的憑證或世代");
}

function fence(previous,runId,candidate,recorded) {
  dedicated(previous,runId);
  const user = "fc_"+runId;
  const existing = previous("ACL","USERS");
  requireState(existing.length === 3 && ["default","ops",user].every(name=>existing.includes(name)),
    "存在未確認的舊主寫入者");
  const used=new Set([...protectedRole(previous,"ops"),...protectedRole(previous,user)]);
  const marker=previous("HGET",authority,"generation");
  const epoch=recorded ?? (typeof marker==="string" ? marker.slice(runId.length+1) : null);
  requireState(typeof epoch==="string" && generation.test(epoch) && (marker===null || marker===runId+":"+epoch),
    "無法確認舊主世代");
  if (candidate) distinct({used,epoch},candidate);
  if (marker===null) {
    for (const key of quotas) {
      const seed=previous("HGET",key,"seed");
      requireState(seed===null || seed===runId+":"+epoch,"舊主世代與配額種子衝突");
    }
  }
  requireState(previous("ACL","DELUSER",user) === 1,"舊角色隔離結果未明");
  const verify = () => {
    dedicated(previous,runId);
    const remaining = previous("ACL","USERS").sort();
    requireState(remaining.length === 2 && remaining[0] === "default" && remaining[1] === "ops","舊角色未隔離");
  };
  verify();
  const receipt=Object.freeze({runId,verify,observed:performance.now(),wall:Date.now()});
  fences.set(receipt,{used,epoch});
  return receipt;
}

function checkFence(proof,runId) {
  requireState(fences.has(proof) && proof.runId !== runId, "缺少可信的舊主隔離證明");
  requireState(performance.now() - proof.observed >= safetyMs && Date.now() - proof.wall >= safetyMs, "配額安全期限未滿");
  proof.verify();
}

function provision(run, input, proof) {
  const {runId,epoch} = input;
  const digest=deploymentDigest(input);
  if (proof !== "first-deployment") {
    checkFence(proof,runId);
    distinct(fences.get(proof),input);
  }
  initialState(run,runId,digest);
  const user = "fc_"+runId;
  const marker = runId+":"+epoch;
  acl(run,user);
  for(const key of [authority,...quotas]) {
    const field = key===authority ? "generation" : "seed";
    requireState(run("HSETNX",key,field,marker) === 1 && run("HGET",key,field) === marker &&
      run("HLEN",key) === 1 && run("PTTL",key) === -1,"預置標記不完整");
  }
  dedicated(run,runId,digest);
  if (proof !== "first-deployment") {
    checkFence(proof,runId);
    fences.delete(proof);
  }
  requireState(run("ACL","SETUSER",user,"#"+digest,"on") === "OK","啟用結果未明，須隔離查證");
  return user;
}

async function main(action) {
  const buffers=[];
  const load = key => {
    const value=secret(process.env[key]);
    buffers.push(value);
    return value;
  };
  const open = prefix => transport("/usr/bin/redis-cli",["-s",authorizedPath(process.env[prefix+"SOCKET"],true),"--json"],
    "ops",load(prefix+"PASSWORD_FILE"));
  try {
    const run = open("FC_OPS_");
    const current = readInfo(run,"server").run_id;
    if (action === "inspect") {
      dedicated(run,current);
      console.log("已驗證專屬 Redis 程序",current);
      return;
    }
    requireState(action === "first-deployment" || action === "recover","未知操作");
    const input = {runId:process.env.FERRUM_REDIS_RUN_ID,epoch:process.env.FERRUM_REDIS_EPOCH,
      password:load("FERRUM_REDIS_PASSWORD_FILE")};
    requireState(current === input.runId && generation.test(input.epoch) && !input.password.equals(buffers[0]),"部署憑證或世代無效");
    initialState(run,current,deploymentDigest(input));
    let proof=action;
    if (action === "recover") {
      requireState(processId.test(process.env.FC_OLD_RUN_ID) && process.env.FC_OLD_RUN_ID !== current,"舊主身分錯誤");
      proof=fence(open("FC_OLD_"),process.env.FC_OLD_RUN_ID,input,process.env.FC_OLD_EPOCH);
      while (performance.now() - proof.observed < safetyMs) {
        await delay(Math.ceil(safetyMs - (performance.now() - proof.observed)));
      }
    }
    console.log("已預置配額與角色",provision(run,input,proof));
  } finally { for(const buffer of buffers) buffer.fill(0); }
}

module.exports={transport,readInfo,dedicated,initialState,provision,fence,checkFence,authority,quotas,safetyMs};
if(require.main===module) main(process.argv[2]).catch(()=>{
  console.error("配額維運未完成，請隔離節點並核對狀態，禁止自動重送。");
  process.exitCode=1;
});
