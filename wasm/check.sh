#!/usr/bin/env bash
# cargo check of imre-runtime for $IMRE_WASI_TARGET (default wasm32-wasip1); prints an error summary.
set -uo pipefail
cd "$(dirname "$0")/.."
. wasm/env.sh
out=${1:-wasm/last-check.txt}
"$CARGO" +"$WASI_TOOLCHAIN" check -p imre-runtime --target "$IMRE_WASI_TARGET" --message-format=short >"$out" 2>&1
status=$?
echo "exit=$status errors=$(grep -c '^crates.*: error' "$out") (log: $out)"
exit $status
