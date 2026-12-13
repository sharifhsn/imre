#!/usr/bin/env bash
# Link C sources with the Asyncify imre_fiber backend.
# usage: build.sh OUT.wasm SOURCE.c...   (or set MAIN_WASM to a linked program)
# FIBER_WAT replaces imre_fiber.wat (wasm/coop/run.sh passes a variant).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
. "$here/../../env.sh"
out=$1; shift
tmp=$(mktemp -d "${TMPDIR:-$HOME/.cache}/imre-asyncify.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
main=${MAIN_WASM:-}
if [ -z "$main" ]; then
  main=$tmp/main.wasm
  "$WASI_SDK/bin/clang" --target=wasm32-wasip1 --sysroot="$WASI_SDK/share/wasi-sysroot" -O2 \
    -Wl,-z,stack-size=1048576 -Wl,--export=__stack_pointer "$@" -o "$main"
fi
F="--enable-bulk-memory --enable-sign-ext --enable-mutable-globals --enable-nontrapping-float-to-int --enable-multivalue --enable-reference-types"
"$BINARYEN/wasm-opt" -g $F -O2 --asyncify --pass-arg=asyncify-imports@imre_fiber.suspend "$main" -o "$tmp/async.wasm"
"$BINARYEN/wasm-as" $F "${FIBER_WAT:-$here/imre_fiber.wat}" -o "$tmp/fiber.wasm"
"$BINARYEN/wasm-merge" -g $F "$tmp/async.wasm" imre_main "$tmp/fiber.wasm" imre_fiber -o "$out"
