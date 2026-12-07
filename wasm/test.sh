#!/usr/bin/env bash
# Regression run of the WASI port: build each example for each target and
# fiber backend, run it under wasmtime and compare stdout with CPython (or
# with examples/NAME.wasi.txt where WASI intentionally differs).
# usage: wasm/test.sh [target...]   (default: wasm32-wasip1 wasm32-wasip2)
# The network examples run on wasm32-wasip2 against a local http.server.
set -uo pipefail
cd "$(dirname "$0")/.."
targets=${*:-wasm32-wasip1 wasm32-wasip2}
work=$(mktemp -d "${TMPDIR:-$PWD/target}/imre-wasm-test.XXXXXX")
trap 'kill $server 2>/dev/null; rm -rf "$work"' EXIT
mkdir -p "$work/www" && echo '<h1>imre wasm test</h1>' >"$work/www/index.html"
port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
python3 -m http.server "$port" --bind 127.0.0.1 --directory "$work/www" >/dev/null 2>&1 &
server=$!
failures=0

check() { # check <label> <expected file> <program> [args...]
  local label=$1 expected=$2 target=$3 backend=$4; shift 4
  if IMRE_WASI_TARGET=$target IMRE_WASM_STRIP=1 wasm/hello.sh "$backend" "$@" >"$work/out" 2>"$work/err" &&
    diff -q <(sed 's/wasm32-wasip[0-9]/TARGET/' "$expected") <(sed 's/wasm32-wasip[0-9]/TARGET/' "$work/out") >/dev/null; then
    echo "PASS $label"
  else
    echo "FAIL $label"
    diff <(sed 's/wasm32-wasip[0-9]/TARGET/' "$expected") <(sed 's/wasm32-wasip[0-9]/TARGET/' "$work/out") | head -5
    grep -v '^warning\|^ *|\|^ *=\|-->\|Compiling\|Finished' "$work/err" | tail -4
    failures=$((failures + 1))
  fi
}

for name in hello fibers records union_bytes; do
  python3 "wasm/examples/$name.py" >"$work/$name.expected"
done
python3 wasm/examples/net_tcp.py >"$work/net_tcp.expected"
printf 'HTTP/1.0 200 OK\n' >"$work/net_http.expected"

for target in $targets; do
  for backend in wasmfx asyncify; do
    for name in hello fibers records union_bytes; do
      check "$target $backend $name" "$work/$name.expected" "$target" "$backend" "wasm/examples/$name.py"
    done
    check "$target $backend unsupported" wasm/examples/unsupported.wasi.txt "$target" "$backend" wasm/examples/unsupported.py
    if [ "$target" = wasm32-wasip2 ]; then
      check "$target $backend net_tcp" "$work/net_tcp.expected" "$target" "$backend" wasm/examples/net_tcp.py
      # Only the status line: the byte count depends on the server's headers.
      IMRE_WASI_TARGET=$target IMRE_WASM_STRIP=1 wasm/hello.sh "$backend" wasm/examples/net_http.py localhost "$port" / 2>/dev/null |
        head -1 >"$work/http.out"
      if diff -q "$work/net_http.expected" "$work/http.out" >/dev/null; then echo "PASS $target $backend net_http"; else
        echo "FAIL $target $backend net_http: $(cat "$work/http.out")"; failures=$((failures + 1)); fi
    fi
  done
done
echo "failures: $failures"
exit $((failures > 0))
