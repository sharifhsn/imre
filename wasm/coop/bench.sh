#!/usr/bin/env bash
# Wall time of the thread examples and one single-threaded CPU program:
# CPython, native Imre, wasm32-wasip1-threads under imre-host (wasmfx), and
# wasm32-wasip3 components with cooperative threads (🧵) under wasmtime 48.
# imre-host compiles the module on every run, so the p3 rows that use
# `wasmtime run -C cache=n` include compilation the same way; "p3 precompiled"
# runs a `wasmtime compile` artifact and shows execution alone.
# usage: wasm/coop/bench.sh OUTDIR   (after wasm/coop/build-runtime.sh and a
#        release imre-compiler; run on a quiet host: nothing in `metro status`)
set -euo pipefail
cd "$(dirname "$0")/../.."
. wasm/env.sh
out=${1:?OUTDIR}
mkdir -p "$out"
programs=${PROGRAMS:-"thread_start lock_pingpong threads futures cpu_calls"}
native=$CARGO_TARGET_DIR/coop-bench
mkdir -p "$native"
P3=component-model-threading=y,component-model-async=y
FX=$P3,stack-switching=y,function-references=y,exceptions=y,gc=y,multi-memory=y

for p in $programs; do
  src=wasm/examples/$p.py
  "$CARGO_TARGET_DIR/release/imre" build "$src" -o "$native/$p" >/dev/null 2>&1
  IMRE_WASI_TARGET=wasm32-wasip1-threads wasm/hello.sh wasmfx "$src" >/dev/null 2>&1
  wasm/coop/run.sh asyncify "$src" >/dev/null 2>&1
  cp wasm/build/coop/$p.wasm "$native/$p.p3-asyncify.wasm"
  wasm/coop/run.sh wasmfx "$src" >/dev/null 2>&1
  cp wasm/build/coop/$p.wasm "$native/$p.p3-wasmfx.wasm"
  "$WASMTIME" compile -W "$FX" "$native/$p.p3-wasmfx.wasm" -o "$native/$p.p3-wasmfx.cwasm"
done

for p in $programs; do
  src=wasm/examples/$p.py
  hyperfine -N --warmup 1 --runs "${RUNS:-10}" --export-json "$out/$p.json" \
    -n "cpython" "python3 $src" \
    -n "native" "$native/$p" \
    -n "p1-threads imre-host" "$IMRE_HOST --dir . wasm/build/wasm32-wasip1-threads/$p.wasm" \
    -n "p3 asyncify" "$WASMTIME run -C cache=n --dir . -W $P3 $native/$p.p3-asyncify.wasm" \
    -n "p3 wasmfx" "$WASMTIME run -C cache=n --dir . -W $FX $native/$p.p3-wasmfx.wasm" \
    -n "p3 wasmfx precompiled" "$WASMTIME run --allow-precompiled --dir . -W $FX $native/$p.p3-wasmfx.cwasm" \
    2>&1 | tee -a "$out/hyperfine.txt"
done
