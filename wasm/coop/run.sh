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

# The fiber modules switch the `__stack_pointer` global. Under cooperative
# threads the stack pointer is context slot 0: code imports
# env.__wasm_{get,set}_stack_pointer and wit-component (component new) wires
# them to `canon context.{get,set} i32 0`.
coop_fiber() {
  sed -e 's|(import "imre_main" "__stack_pointer" (global $sp (mut i32)))|(import "env" "__wasm_get_stack_pointer" (func $sp_get (result i32))) (import "env" "__wasm_set_stack_pointer" (func $sp_set (param i32)))|' \
    -e 's/global\.get \$sp)/call $sp_get)/g' -e 's/global\.set \$sp /call $sp_set /g' "$1" >"$2"
  ! grep -n '\$sp\b' "$2" | grep -v 'sp_get\|sp_set'
}

run=("$WASMTIME" run -C cache=n --dir . -W component-model-threading=y,component-model-async=y)
case $backend in
wasmfx)
  F="--enable-stack-switching --enable-reference-types --enable-gc --enable-multimemory --enable-exception-handling --enable-bulk-memory --enable-sign-ext --enable-mutable-globals --enable-nontrapping-float-to-int --enable-multivalue --enable-tail-call --enable-extended-const"
  coop_fiber wasm/fiber/wasmfx/imre_fiber.wat "$out/imre_fiber_ss.wat"
  "$BINARYEN/wasm-as" $F "$out/imre_fiber_ss.wat" -o "$out/imre_fiber_ss.wasm"
  "$BINARYEN/wasm-merge" -g $F "$out/$name.main.wasm" imre_main "$out/imre_fiber_ss.wasm" imre_fiber -o "$out/$name.core.wasm"
  run[-1]+=,stack-switching=y,function-references=y,exceptions=y,gc=y,multi-memory=y
  ;;
asyncify)
  coop_fiber wasm/fiber/asyncify/imre_fiber.wat "$out/imre_fiber_async.wat"
  MAIN_WASM="$out/$name.main.wasm" FIBER_WAT="$out/imre_fiber_async.wat" wasm/fiber/asyncify/build.sh "$out/$name.core.wasm"
  ;;
*) echo "unknown backend $backend" >&2; exit 2 ;;
esac
"$WASM_TOOLS" component new "$out/$name.core.wasm" -o "$out/$name.wasm" --skip-validation
"${run[@]}" "$out/$name.wasm" "$@"
