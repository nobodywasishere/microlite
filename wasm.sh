#!/bin/sh
set -eu
cd "$(dirname "$0")"
: "${WASI_SYSROOT:?Set WASI_SYSROOT to a wasi-sdk share/wasi-sysroot directory}"
export CC_wasm32_wasip1="${CC_wasm32_wasip1:-clang}"
export AR_wasm32_wasip1="${AR_wasm32_wasip1:-llvm-ar}"
export CFLAGS_wasm32_wasip1="--sysroot=$WASI_SYSROOT -DNDEBUG"
# Only the WASM host needs a cdylib. A native cdylib collides with the
# integration-test rlib when Cargo builds both panic strategies with LTO.
cargo rustc -p microlite --locked --release --target wasm32-wasip1 --lib --crate-type cdylib
mkdir -p extension
cp target/wasm32-wasip1/release/microlite.wasm extension/
