#!/usr/bin/env bash
# End-to-end test of imre:host/process: a wasm32-wasip2 guest spawns real
# processes through imre-host. Also checks that without --allow-process the
# host refuses, and (when wac is installed) that the stub-plugged guest runs
# on plain wasmtime and reports unsupported.
set -euo pipefail
cd "$(dirname "$0")"
. ../env.sh
out=$CARGO_TARGET_DIR/host-e2e
mkdir -p "$out"
[ -x "$IMRE_HOST" ] || ./build.sh
(cd e2e && CARGO_TARGET_DIR=$out "$CARGO" +"$WASI_TOOLCHAIN" build --release --target wasm32-wasip2)
guest=$out/wasm32-wasip2/release/imre-process-e2e.wasm
failures=0
check() { # check <label> <expected> <command...>
  local label=$1 expected=$2; shift 2
  if diff <("$@" 2>&1) "$expected"; then echo "PASS $label"; else echo "FAIL $label"; failures=$((failures + 1)); fi
}
check "allowed" e2e/expected-allowed.txt "$IMRE_HOST" --allow-process "$guest"
check "denied" e2e/expected-denied.txt "$IMRE_HOST" "$guest"
(cd stub && CARGO_TARGET_DIR=$out "$CARGO" +"$WASI_TOOLCHAIN" build --release --target wasm32-wasip2)
if command -v wac >/dev/null; then
  wac plug "$guest" --plug "$out/wasm32-wasip2/release/imre_process_stub.wasm" -o "$out/e2e.portable.wasm"
  check "stub on wasmtime" e2e/expected-denied.txt "$WASMTIME" run "$out/e2e.portable.wasm"
else
  echo "SKIP stub on wasmtime (wac not installed: cargo install wac-cli)"
fi
echo "failures: $failures"
exit $((failures > 0))
