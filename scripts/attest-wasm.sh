#!/usr/bin/env bash
# Builds crates/nb-attest for the website. Run it after a change there or in third_party, and commit both files it writes.
# A test compares the second one with the sources, so a forgotten build can't be published.
set -euo pipefail
cd "$(dirname "$0")/.."
rustup target add wasm32-unknown-unknown >/dev/null 2>&1 || true
export RUSTFLAGS="--remap-path-prefix=$HOME=~ --remap-path-prefix=$PWD=."
cargo rustc -p nb-attest --profile wasm --lib --crate-type cdylib --target wasm32-unknown-unknown
out=apps/web/src/web/nb_attest
cp "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/wasm/nb_attest.wasm" "$out.wasm"
find crates/nb-attest/Cargo.toml crates/nb-attest/src third_party -type f ! -name '.*' ! -name Cargo.lock ! -path '*/target/*' | LC_ALL=C sort | xargs shasum -a 256 | shasum -a 256 | cut -d' ' -f1 > "$out.sources"
ls -l "$out.wasm"
