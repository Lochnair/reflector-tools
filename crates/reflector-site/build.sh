#!/bin/sh
# Builds dist/site.js, the single file bunny takes. Needs the wasm32 target and
# a wasm-bindgen CLI of the version in Cargo.lock.
set -eu
cd "$(dirname "$0")/../.."
cargo build --release --locked --target wasm32-unknown-unknown -p reflector-site
wasm-bindgen --target web --no-typescript --out-dir target/site \
  target/wasm32-unknown-unknown/release/reflector_site.wasm
mkdir -p dist
{
  cat target/site/reflector_site.js
  printf 'const WASM = "%s";\n' "$(base64 <target/site/reflector_site_bg.wasm | tr -d '\n')"
  cat crates/reflector-site/shim.js
} >dist/site.js
