#!/usr/bin/env bash
# Builds the bridge (crates/bindings, feature `web`) as WebAssembly and generates its JavaScript
# glue and TypeScript declarations into src/bridge/. Run after every change to app-core or the
# bridge; `pnpm dev`, the type check and the build all use what it generates.
set -euo pipefail
cd "$(dirname "$0")/../../.."   # the workspace root

out=apps/web/src/bridge
cargo build --quiet --release -p bindings --target wasm32-unknown-unknown --no-default-features --features web

# The CLI must be the crate's exact version, or the glue does not fit the module.
crate=$(cargo metadata --format-version 1 --locked --all-features \
  | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "wasm-bindgen"))')
cli=$(wasm-bindgen --version 2>/dev/null | awk '{print $2}') \
  || { echo "wasm-bindgen missing: the zdack dev shell has it, or cargo install --locked wasm-bindgen-cli --version $crate" >&2; exit 1; }
[[ "$cli" == "$crate" ]] \
  || { echo "wasm-bindgen CLI $cli does not match the wasm-bindgen crate $crate: install the CLI of version $crate" >&2; exit 1; }

rm -rf "$out"
wasm-bindgen --target web --out-dir "$out" target/wasm32-unknown-unknown/release/zdack_app.wasm
