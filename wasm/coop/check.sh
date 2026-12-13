#!/usr/bin/env bash
# Component-model cooperative threads (🧵) on stock wasmtime 48: a C pthreads
# program built against wasi-sdk 34's experimental-coop-threads sysroot.
# usage: wasm/coop/check.sh   (expects "counter 4000")
set -euo pipefail
cd "$(dirname "$0")/../.."
. wasm/env.sh
out=${CARGO_TARGET_DIR:-target}/coop; mkdir -p "$out"
"$WASI_SDK/bin/clang" --target=wasm32-wasip3 --sysroot="$WASI_SDK/share/wasi-sysroot/experimental-coop-threads" \
  -pthread -O2 wasm/coop/pthreads.c -o "$out/pthreads.wasm"
"$WASMTIME" run -W component-model-threading=y,component-model-async=y "$out/pthreads.wasm"
