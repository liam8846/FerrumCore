set -euo pipefail
out=target/rc
work=$(mktemp -d)
suffix=''
host=$(rustc -vV | sed -n 's/^host: //p')
case "$host" in
  x86_64-unknown-linux-gnu)
    arch=linux_amd64
    syft=ad92bd3ec1b94a3df01d4d0aec199afa9c42b72e86da436ff5f837914d32706b
    grype=f1ba7e2917ee1395618de20a98da0aa7c0fb1788927797651047c50502a37538 ;;
  aarch64-unknown-linux-gnu)
    arch=linux_arm64
    syft=8efe605309c98798e1ee0cffdcf8c05ca26819b4cd44c0b03650f1e963e9bdb6
    grype=819e5be3d9516432fedb7b6b56df7306c3a16607606dfc05826eefbb00e471da ;;
  x86_64-pc-windows-msvc)
    arch=windows_amd64
    suffix=.exe
    syft=0a10e03ffd124c304fd7e7491262dba2e5f68eb12378b106d7525146675b2e3a ;;
  *) exit 1 ;;
esac

fetch_tool() {
  local name=$1 version=$2 hash=$3 format=tar.gz
  if [[ -n "$suffix" ]]; then format=zip; fi
  (
    cd "$work"
    curl --retry 3 -fsSL "https://github.com/anchore/$name/releases/download/v$version/${name}_${version}_$arch.$format" -o archive
    echo "$hash  archive" | sha256sum -c -
    if [[ -n "$suffix" ]]; then
      pwsh -NoProfile -NonInteractive -Command '[IO.Compression.ZipFileExtensions]::ExtractToFile([IO.Compression.ZipFile]::OpenRead("archive").GetEntry("syft.exe"), "syft.exe")'
    else
      tar -xzf archive "$name"
    fi
  )
}

sha256sum -c <(grep -E '^[a-f0-9]{64} [ *]' "$out/evidence.txt")
fetch_tool syft 1.57.2 "$syft"
export SYFT_CHECK_FOR_APP_UPDATE=false GRYPE_CHECK_FOR_APP_UPDATE=false
inventory() {
  local destination="$out" lock
  local options=()
  if [[ "$2" == workspace ]]; then
    destination=$(mktemp -d target/rc-material-XXXXXXXXXX)
    lock=$(sha256sum Cargo.lock | cut -d' ' -f1)
    options=(--source-name ferrumcore-workspace --source-version "sha256-$lock")
  fi
  "$work/syft$suffix" scan "$1" "${options[@]}" -o "cyclonedx-json=$destination/$2.cdx.json" -o "spdx-json=$destination/$2.spdx.json"
  node -e 'const fs=require("fs"), read=x=>JSON.parse(fs.readFileSync(process.argv[1]+x)); if(!read(".cdx.json").components?.length || !read(".spdx.json").packages?.length)process.exit(1)' "$destination/$2"
  if [[ "$2" == workspace ]]; then
    node -e 'require("./.github/scripts/provenance.cjs").workspaceInventory(process.argv[1])' "$destination"
    cp "$destination/workspace.cdx.json" "$destination/workspace.spdx.json" "$out/"
  fi
}
cargo fetch --locked
mkdir "$work/deps"
cp Cargo.lock "$work/deps/"
deps="$work/deps"
if [[ -n "$suffix" ]]; then deps=$(cygpath -m "$deps"); fi
inventory "dir:$deps" workspace
sha256sum "$out"/workspace.*.json >> "$out/evidence.txt"
if [[ -n "$suffix" ]]; then exit 0; fi

fetch_tool grype 0.122.1 "$grype"
container_target=${host%-gnu}-musl
container_key=${container_target//-/_}
rustup target add "$container_target"
env "CARGO_TARGET_${container_key^^}_RUSTFLAGS=-C target-feature=+crt-static" "CC_${container_key}=musl-gcc" \
  cargo build --locked --release --all-features --target "$container_target" -p ferrumcore-server --bin ferrumcore-server
container_server="$out/ferrumcore-server-$container_target"
cp "${CARGO_TARGET_DIR:-target}/$container_target/release/ferrumcore-server" "$container_server"
readelf -lW -dW "$container_server" > "$out/container-linkage.txt"
if grep -Eq '^[[:space:]]+INTERP[[:space:]]|\(NEEDED\)' "$out/container-linkage.txt"; then
  echo '容器執行檔須靜態連結' >&2
  exit 1
fi
sha256sum "$container_server" "$out/container-linkage.txt" >> "$out/evidence.txt"
mkdir "$work/context"
cp "$container_server" "$work/context/ferrumcore-server"
cp config/default.toml deploy/Dockerfile "$work/context/"
docker build --iidfile "$work/id" "$work/context"
image=$(cat "$work/id")
docker image inspect --format '{{.Id}} {{.Architecture}} {{.Config.User}}' "$image" | tee "$out/image.txt"
test "$(docker image inspect --format '{{.Config.User}}' "$image")" = '65532:65532'
cid=$(docker run -d --read-only --network none --cap-drop ALL --security-opt no-new-privileges "$image")
trap 'docker rm -f "$cid" >/dev/null' EXIT
pid=$(docker inspect --format '{{.State.Pid}}' "$cid")
test "$pid" -gt 1
sudo nsenter --target "$pid" --net curl -fsS --retry 5 --retry-connrefused --max-time 3 http://127.0.0.1:3000/health/ready
docker stop --timeout 20 "$cid"
test "$(docker inspect --format '{{.State.ExitCode}}' "$cid")" = 0
docker cp "$cid:/app/server" "$work/installed"
cmp "$container_server" "$work/installed"
archive=$(mktemp -d target/rc-inventory-XXXXXXXXXX)/image.tar
docker save "$image" -o "$archive"
sha256sum "$archive" deploy/Dockerfile "$out/image.txt" >> "$out/evidence.txt"
inventory "docker-archive:$archive" image
sha256sum "$out"/image.*.json >> "$out/evidence.txt"
node - "$out/image.cdx.json" <<'JS'
const fs = require('node:fs')
const components = JSON.parse(fs.readFileSync(process.argv[2], 'utf8')).components
if (components.some(({name}) => /^glibc(?:-|$)/.test(name))) {
  console.error('容器物料清單包含 glibc')
  process.exitCode = 1
}
JS
status=0
scan="${archive%/*}/vulnerabilities.json"
GRYPE_DB_CACHE_DIR="${archive%/*}/db" "$work/grype" "docker-archive:$archive" --fail-on high -o json > "$scan" || status=$?
node - "$scan" "$archive" <<'JS'
const fs = require('node:fs')
const file = process.argv[2]
const entry = fs.lstatSync(file)
if (!entry.isFile() || !entry.size || entry.size > 33554432) throw Error('掃描報告大小或型別不符')
let report
try { report = JSON.parse(fs.readFileSync(file,'utf8')) }
catch { throw Error('掃描報告無法解析') }
require('./.github/scripts/provenance.cjs').scanInventory(report,process.argv[3])
JS
cp "$scan" "$out/vulnerabilities.json"
sha256sum "$out/vulnerabilities.json" >> "$out/evidence.txt"
exit "$status"
