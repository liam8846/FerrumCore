set -euo pipefail
out=target/rc
mkdir -p "$out"
node .github/scripts/provenance.cjs --capture > "$out/inputs.json"
host=$(rustc -vV | sed -n 's/^host: //p')
case "$host" in
  x86_64-pc-windows-msvc) suffix=.exe; flags=(-C link-arg=/Brepro) ;;
  x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu) suffix=''; flags=() ;;
  *) echo "不支援的 RC 目標 $host" >&2; exit 1 ;;
esac
if [[ -n "${1:-}" && "$host" != "$1" ]]; then exit 1; fi
cargo xtask release-plan > "$out/plan.json"
node .github/scripts/rc-plan.cjs "$out/plan.json"
for app in ferrumcore-server ferrumcore-migrator; do
  MSYS2_ARG_CONV_EXCL="link-arg=/Brepro" cargo rustc --locked --release --all-features -p "$app" --bin "$app" -- "${flags[@]}"
done
bin="${CARGO_TARGET_DIR:-target}/release"
server="$bin/ferrumcore-server$suffix"
migrator="$bin/ferrumcore-migrator$suffix"
"$server" --check
"$server" --schema > "$out/schema.json"
"$server" --openapi > "$out/default.json"
FERRUM__MODULES__EXAMPLE__ENABLED=true "$server" --openapi > "$out/example.json"
"$migrator" --plan > "$out/migrations.txt"
node - "$out" <<'JS'
const fs = require('node:fs')
const assert = require('node:assert/strict')
const path = process.argv[2]
const read = file => fs.readFileSync(path + '/' + file, 'utf8')
assert.equal(JSON.parse(read('schema.json')).type, 'object')
const basic = JSON.parse(read('default.json'))
assert.deepEqual(basic.paths, {})
const api = JSON.parse(read('example.json'))
assert.equal(api.openapi, '3.1.0')
assert.ok(api.paths['/api/v1/greet'].post)
const migrations = read('migrations.txt').trim().split(/\r?\n/)
const expected = []
for (const [name, count] of [['auth', 18], ['example', 2]]) {
  const dir = 'modules/' + name + '/migrations'
  const files = fs.readdirSync(dir).filter(file => file.endsWith('.sql')).sort()
  assert.equal(files.length, count)
  files.forEach((file, index) => {
    const revision = index + 1
    assert.ok(file.startsWith(String(revision).padStart(3, '0') + '_'))
    const digest = require('node:crypto').createHash('sha256').update('ferrum-migration-v1\0')
    for (const key of (index ? [revision, index] : [revision])) {
      const version = Buffer.alloc(4)
      version.writeUInt32BE(key)
      digest.update(name + '\0').update(version)
    }
    digest.update('\0').update(fs.readFileSync(dir + '/' + file))
    expected.push(name + '@' + revision + ' sha256=' + digest.digest('hex'))
  })
}
assert.deepEqual(migrations, expected)
JS
node .github/scripts/provenance.cjs --verify
{
  git rev-parse HEAD 'HEAD^{tree}'
  rustc -vV
  cargo -V
  echo "release --all-features ${flags[*]}"
  sha256sum Cargo.lock "$server" "$migrator" "$out"/{inputs,plan,schema,default,example}.json "$out/migrations.txt"
} > "$out/evidence.txt"
cat "$out/evidence.txt"
