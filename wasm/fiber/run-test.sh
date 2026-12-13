#!/usr/bin/env bash
# Build and run the imre_fiber conformance test against a backend.
# usage: wasm/fiber/run-test.sh [wasmfx|asyncify]
set -euo pipefail
cd "$(dirname "$0")"
. ../env.sh
backend=${1:-wasmfx}
mkdir -p build
CC="$WASI_SDK/bin/clang --target=wasm32-wasip1 --sysroot=$WASI_SDK/share/wasi-sysroot -O2"
F="--enable-stack-switching --enable-reference-types --enable-gc --enable-multimemory --enable-exception-handling --enable-bulk-memory --enable-sign-ext --enable-mutable-globals --enable-nontrapping-float-to-int --enable-multivalue"
case $backend in
wasmfx)
  $CC -Wl,-z,stack-size=1048576 -Wl,--export=__stack_pointer test/fiber_test.c -o build/test_main.wasm
  "$BINARYEN/wasm-as" $F wasmfx/imre_fiber.wat -o build/imre_fiber_ss.wasm
  "$BINARYEN/wasm-merge" -g $F build/test_main.wasm imre_main build/imre_fiber_ss.wasm imre_fiber -o build/test_ss.wasm
  "$WASMTIME" run -C cache=n -W stack-switching=y,function-references=y,exceptions=y,gc=y,multi-memory=y build/test_ss.wasm
  ;;
asyncify)
  ./asyncify/build.sh build/test_asyncify.wasm test/fiber_test.c
  "$WASMTIME" run -C cache=n build/test_asyncify.wasm
  ;;
*) echo "unknown backend $backend" >&2; exit 2 ;;
esac
