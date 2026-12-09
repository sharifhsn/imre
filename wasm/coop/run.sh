#!/usr/bin/env bash
# Compile a Python program with Imre for wasm32-wasip3 against wasi-sdk 34's
# experimental-coop-threads sysroot and run it as a component with
# cooperative threads (🧵) under stock wasmtime 48.
# usage: wasm/coop/run.sh [asyncify|wasmfx] program.py [args...]
# Needs the runtime from wasm/coop/build-runtime.sh and the native compiler
# (cargo build --release -p imre-compiler).
set -euo pipefail
cd "$(dirname "$0")/../.."
. wasm/env.sh
backend=${1:-asyncify}
source=${2:?program.py}
shift 2
target=wasm32-wasip3
sysroot=$WASI_SDK/share/wasi-sysroot/experimental-coop-threads
runtime=$CARGO_TARGET_DIR/coop-runtime/$target/release/libimre_runtime.a
out=wasm/build/coop
mkdir -p "$out"
name=$(basename "$source" .py)

"$CARGO_TARGET_DIR/release/imre" build "$source" -o "$out/$name.main.wasm" \
  --target "$target" --clang "$WASI_SDK/bin/clang" --runtime "$runtime" \
  -C "link-arg=--sysroot=$sysroot" -C link-arg=-pthread \
  -C link-arg=-lwasi-emulated-signal \
  -C link-arg=-lwasi-emulated-process-clocks \
  -C link-arg=-lwasi-emulated-getpid \
  -C link-arg=-lwasi-emulated-mman

run=("$WASMTIME" run -C cache=n --dir . -W component-model-threading=y,component-model-async=y)
case $backend in
wasmfx)
  F="--enable-stack-switching --enable-reference-types --enable-gc --enable-multimemory --enable-exception-handling --enable-bulk-memory --enable-sign-ext --enable-mutable-globals --enable-nontrapping-float-to-int --enable-multivalue --enable-tail-call --enable-extended-const"
  "$BINARYEN/wasm-as" $F wasm/fiber/wasmfx/imre_fiber.wat -o "$out/imre_fiber_ss.wasm"
  "$BINARYEN/wasm-merge" -g $F "$out/$name.main.wasm" imre_main "$out/imre_fiber_ss.wasm" imre_fiber -o "$out/$name.core.wasm"
  run[-1]+=,stack-switching=y,function-references=y,exceptions=y,gc=y,multi-memory=y
  ;;
asyncify)
  MAIN_WASM="$out/$name.main.wasm" wasm/fiber/asyncify/build.sh "$out/$name.core.wasm"
  ;;
*) echo "unknown backend $backend" >&2; exit 2 ;;
esac
"$WASM_TOOLS" component new "$out/$name.core.wasm" -o "$out/$name.wasm" --skip-validation
"${run[@]}" "$out/$name.wasm" "$@"
