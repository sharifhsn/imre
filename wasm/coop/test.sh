#!/usr/bin/env bash
# Run the thread examples as wasm32-wasip3 components with cooperative
# threads (🧵) on both fiber backends and compare stdout with CPython.
# usage: wasm/coop/test.sh   (after wasm/coop/build-runtime.sh)
set -uo pipefail
cd "$(dirname "$0")/../.."
work=$(mktemp -d "${TMPDIR:-$HOME/.cache}/imre-coop.XXXXXX")
trap 'rm -rf "$work"' EXIT
norm() { sed 's/wasm32-wasip[0-9]\(-threads\)\?/TARGET/'; }
failures=0
for p in hello threads futures lock_pingpong; do
  python3 "wasm/examples/$p.py" 2>/dev/null | norm >"$work/$p.expected"
  for backend in asyncify wasmfx; do
    timeout 300 wasm/coop/run.sh "$backend" "wasm/examples/$p.py" 2>/dev/null | norm >"$work/$p.out"
    if diff -q "$work/$p.expected" "$work/$p.out" >/dev/null; then
      echo "PASS wasm32-wasip3 coop $backend $p"
    else
      echo "FAIL wasm32-wasip3 coop $backend $p"
      diff "$work/$p.expected" "$work/$p.out" | head -5
      failures=$((failures + 1))
    fi
  done
done
echo "failures: $failures"
[ "$failures" -eq 0 ]
