#!/bin/sh
set -eu
cd "$(dirname "$0")"
: "${WASI_SYSROOT:?Set WASI_SYSROOT to a wasi-sdk share/wasi-sysroot directory}"
export CC_wasm32_wasip1="${CC_wasm32_wasip1:-clang}"
export AR_wasm32_wasip1="${AR_wasm32_wasip1:-llvm-ar}"
export CFLAGS_wasm32_wasip1="--sysroot=$WASI_SYSROOT -DNDEBUG"
# Keep the extension download small while native releases optimize for speed.
CARGO_PROFILE_RELEASE_OPT_LEVEL=s cargo build --locked --release --target wasm32-wasip1 -p microlite-wasm
mkdir -p extension
cp target/wasm32-wasip1/release/microlite_wasm.wasm extension/microlite.wasm
