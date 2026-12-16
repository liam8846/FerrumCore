const fs = require('node:fs')
const path = require('node:path')
const {createHash} = require('node:crypto')
const {execFileSync} = require('node:child_process')
const assert = require('node:assert/strict')
const root = 'target/rc'
const commit = execFileSync('git', ['rev-parse', 'HEAD'], {encoding:'utf8'}).trim()
const evidence = fs.readFileSync(root+'/evidence.txt','utf8')
assert.equal(evidence.split(/\r?\n/)[0],commit)
if (process.env.GITHUB_SHA) assert.equal(commit,process.env.GITHUB_SHA)
const inputs = ['Cargo.lock','rust-toolchain.toml','deploy/Dockerfile','.github/workflows/ci.yml','.github/scripts/rc.sh','.github/scripts/supply.sh','.github/scripts/provenance.cjs']
const digest = file => createHash('sha256').update(fs.readFileSync(file)).digest('hex')
const artifacts = []
for (const line of evidence.split(/\r?\n/)) {
  const match = line.match(/^([a-f0-9]{64}) [ *](.+)$/)
  if (!match) continue
  const [,sha256,file] = match
  if (file.endsWith('/image.tar')) {
    assert.equal(digest(file),sha256)
    artifacts.push({name:'image.tar',sha256})
    continue
  }
  assert.equal(digest(file),sha256)
  if (file !== 'Cargo.lock') artifacts.push({name:path.basename(file),sha256})
}
for (const name of ['server','migrator']) {
  assert.ok(artifacts.some(a=>a.name==='ferrumcore-'+name+(process.platform==='win32'?'.exe':'')))
}
const record = {
  signed:false,commit,run:process.env.GITHUB_RUN_ID,attempt:process.env.GITHUB_RUN_ATTEMPT,
  target:evidence.match(/^host: (\S+)/m)[1],
  inputs:inputs.map(name=>({name,sha256:digest(name)})),
  evidence:digest(root+'/evidence.txt'),artifacts
}
fs.writeFileSync(root+'/provenance.json', JSON.stringify(record,null,2)+'\n')
