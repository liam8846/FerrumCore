set -euo pipefail
tool=$1
target=$(rustc -vV | sed -n 's/^host: //p')
case "$tool:$target" in
  cargo-hack:x86_64-unknown-linux-gnu)
    version=0.6.48
    digest=45c033a88668a4ed9b38505c8ac13c60797d4db7a82a9eee240b4fb57c556eb9 ;;
  cargo-hack:aarch64-unknown-linux-gnu)
    version=0.6.48
    digest=c8e0d91070b6abc5a408ede2ffbe79fcaf012034227a7278d66cf9dc4becd80f ;;
  cargo-hack:x86_64-pc-windows-msvc)
    version=0.6.48
    digest=9736dfe2781b8b4d2d0f3fbc86e176d5774ed03360972084ecfee372bddf1d7d ;;
  cargo-llvm-cov:x86_64-unknown-linux-gnu)
    version=0.9.4
    digest=d01fe75620737e7319bedcee93cd3a44d312ed0c0702cff6d4ea3e1a1f98b482 ;;
  *) echo "不支援的工具或平台" >&2; exit 1 ;;
esac
dir="$RUNNER_TEMP/$tool-bin"
mkdir "$dir"
cd "$dir"
curl -fsSL --retry 3 "https://github.com/taiki-e/$tool/releases/download/v$version/$tool-$target.tar.gz" -o tool.tar.gz
echo "$digest  tool.tar.gz" | sha256sum -c -
binary=$tool
if [[ "$RUNNER_OS" == Windows ]]; then binary+=.exe; fi
tar -xzf tool.tar.gz "$binary"
test "$(./"$binary" "${tool#cargo-}" --version)" = "$tool $version"
echo "$dir" >> "$GITHUB_PATH"
