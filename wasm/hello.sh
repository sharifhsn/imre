#!/usr/bin/env bash
# Compile a Python program with Imre for wasm32-wasip1 and run it under wasmtime.
# usage: wasm/hello.sh [wasmfx|asyncify] [program.py]
# Builds the native compiler and the wasm32-wasip1 runtime (release) first.
set -euo pipefail
cd "$(dirname "$0")/.."
. wasm/env.sh
backend=${1:-wasmfx}
source=${2:-wasm/examples/hello.py}
out=wasm/build
mkdir -p "$out"
name=$(basename "$source" .py)

# IMRE_WASM_PROFILE=debug adds Rust's debug checks (misaligned pointers, overflow).
profile=${IMRE_WASM_PROFILE:-release}
profile_flag=$([ "$profile" = release ] && echo --release || true)
"$CARGO" build --release -p imre-compiler
"$CARGO" +"$WASI_TOOLCHAIN" build $profile_flag -p imre-runtime --target wasm32-wasip1
runtime=$CARGO_TARGET_DIR/wasm32-wasip1/$profile/libimre_runtime.a

# The compiler emits target-independent IR; the wasi-sdk clang compiles it
# for wasm32 and wasm-ld links the runtime and wasi-libc.
"$CARGO_TARGET_DIR/release/imre" build "$source" -o "$out/$name.main.wasm" \
  --target wasm32-wasip1 --clang "$WASI_SDK/bin/clang" --runtime "$runtime" \
  -C "link-arg=--sysroot=$WASI_SDK/share/wasi-sysroot" \
  -C link-arg=-lwasi-emulated-signal \
  -C link-arg=-lwasi-emulated-process-clocks \
  -C link-arg=-lwasi-emulated-getpid \
  -C link-arg=-lwasi-emulated-mman

case $backend in
wasmfx)
  F="--enable-stack-switching --enable-reference-types --enable-gc --enable-multimemory --enable-exception-handling --enable-bulk-memory --enable-sign-ext --enable-mutable-globals --enable-nontrapping-float-to-int --enable-multivalue --enable-tail-call --enable-extended-const"
  "$BINARYEN/wasm-as" $F wasm/fiber/wasmfx/imre_fiber.wat -o "$out/imre_fiber_ss.wasm"
  "$BINARYEN/wasm-merge" -g $F "$out/$name.main.wasm" imre_main "$out/imre_fiber_ss.wasm" imre_fiber -o "$out/$name.wasm"
  "$WASMTIME" run -C cache=n -W stack-switching=y,function-references=y,exceptions=y,gc=y,multi-memory=y --dir . "$out/$name.wasm"
  ;;
asyncify)
  MAIN_WASM="$out/$name.main.wasm" wasm/fiber/asyncify/build.sh "$out/$name.wasm"
  "$WASMTIME" run -C cache=n --dir . "$out/$name.wasm"
  ;;
*) echo "unknown backend $backend" >&2; exit 2 ;;
esac
