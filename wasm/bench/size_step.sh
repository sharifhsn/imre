#!/usr/bin/env bash
# One step of the size hill-climb: build hello/fibers/records for the current
# IMRE_WASI_TARGET and IMRE_WASM_PROFILE on both fiber backends, check the
# output against CPython, apply wasm-opt -Oz, and print brotli/gzip sizes.
# usage: wasm/bench/size_step.sh LABEL   (appends to wasm/bench/out/size-steps.txt)
set -euo pipefail
cd "$(dirname "$0")/../.."
. wasm/env.sh
label=${1:?label}
target=$IMRE_WASI_TARGET
build=wasm/build/$target
work=$(mktemp -d "$PWD/target/size-step.XXXXXX")
trap 'rm -rf "$work"' EXIT
FEATURES="--enable-stack-switching --enable-reference-types --enable-gc --enable-multimemory --enable-exception-handling --enable-bulk-memory --enable-sign-ext --enable-mutable-globals --enable-nontrapping-float-to-int --enable-multivalue --enable-tail-call --enable-extended-const"
for b in wasmfx asyncify; do
  for p in hello fibers records; do
    python3 "wasm/examples/$p.py" >"$work/expected"
    wasm/hello.sh "$b" "wasm/examples/$p.py" >"$work/got" 2>"$work/err" || { tail -5 "$work/err"; exit 1; }
    sed -i 's/wasm32-wasip[0-9]/TARGET/' "$work/expected" "$work/got"
    cmp -s "$work/expected" "$work/got" || { echo "OUTPUT DIFFERS: $b $p"; exit 1; }
    core=$build/$p.wasm
    [ "$target" = wasm32-wasip1 ] || core=$build/$p.core.wasm
    "$BINARYEN/wasm-opt" $FEATURES -Oz --strip-debug --strip-producers "$core" -o "$work/$p.oz.wasm"
    if [ "$target" != wasm32-wasip1 ]; then
      "$WASM_TOOLS" component new "$work/$p.oz.wasm" -o "$work/$p.oz.wasm" --skip-validation
    fi
    read -r raw gz br _ < <(node wasm/bench/compress.mjs "$work/$p.oz.wasm" | head -1)
    printf '%s\t%s\t%s\t%s\t%s\traw %d\tgzip %d\tbrotli %d\n' "$(date -u +%FT%TZ)" "$label" "$target" "$b" "$p" "$raw" "$gz" "$br" |
      tee -a wasm/bench/out/size-steps.txt
  done
done
