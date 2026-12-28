"use strict";
const rust="rust@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a";
const node="node@sha256:57701ab7c5e907b8a28c043c4ae5dad66156fc2016bc05602f07d688cf2c0202";
const scm="buildpack-deps@sha256:f72a59dae9cb6862c944362ab93ec2d99cda8d2b8dbbabfb4b0b8a2ae832ebae";
const toolchain = 'arch=$(uname -m); case "$arch" in x86_64|aarch64) ;; *) exit 2;; esac; '+
  'export RUSTUP_TOOLCHAIN=1.100.1-$arch-unknown-linux-gnu RUSTUP_AUTO_INSTALL=0; '+
  'rustc -V | grep "^rustc 1[.]100[.]1 "; export CARGO_HOME=/work/offline CARGO_NET_OFFLINE=true; ';
module.exports={rust,node,scm,toolchain};
