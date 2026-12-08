#!/usr/bin/env bash
# Regression run of the WASI port: build each example for each target and
# fiber backend, run it under wasmtime and compare stdout with CPython (or
# with examples/NAME.wasi.txt where WASI intentionally differs).
# usage: wasm/test.sh [target...]
#   (default: wasm32-wasip1 wasm32-wasip2 wasm32-wasip1-threads)
# The network examples run on wasm32-wasip2 against a local http.server;
# threads.py runs on wasm32-wasip1-threads under imre-host (wasm/host).
set -uo pipefail
cd "$(dirname "$0")/.."
targets=${*:-wasm32-wasip1 wasm32-wasip2 wasm32-wasip1-threads}
work=$(mktemp -d "${TMPDIR:-$PWD/target}/imre-wasm-test.XXXXXX")
trap 'kill $server 2>/dev/null; rm -rf "$work"' EXIT
mkdir -p "$work/www/sub" && echo '<h1>imre wasm test</h1>' >"$work/www/index.html"
echo hello >"$work/www/sub/index.html"
port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
python3 -m http.server "$port" --bind 127.0.0.1 --directory "$work/www" >/dev/null 2>&1 &
server=$!
failures=0

check() { # check <label> <expected file> <program> [args...]
  local label=$1 expected=$2 target=$3 backend=$4; shift 4
  if IMRE_WASI_TARGET=$target wasm/hello.sh "$backend" "$@" >"$work/out" 2>"$work/err" &&
    diff -q <(sed 's/wasm32-wasip[0-9]\(-threads\)\?/TARGET/' "$expected") <(sed 's/wasm32-wasip[0-9]\(-threads\)\?/TARGET/' "$work/out") >/dev/null; then
    echo "PASS $label"
  else
    echo "FAIL $label"
    diff <(sed 's/wasm32-wasip[0-9]\(-threads\)\?/TARGET/' "$expected") <(sed 's/wasm32-wasip[0-9]\(-threads\)\?/TARGET/' "$work/out") | head -5
    grep -v '^warning\|^ *|\|^ *=\|-->\|Compiling\|Finished' "$work/err" | tail -4
    failures=$((failures + 1))
  fi
}

for name in hello fibers records union_bytes text_parts; do
  python3 "wasm/examples/$name.py" >"$work/$name.expected"
done
python3 wasm/examples/net_tcp.py >"$work/net_tcp.expected"
python3 wasm/examples/threads.py >"$work/threads.expected" 2>/dev/null
python3 wasm/examples/futures.py >"$work/futures.expected"
# errno numbers are WASI's own: ENOENT is 44.
python3 wasm/examples/subprocess_host.py | sed 's/\[Errno 2\]/[Errno 44]/' >"$work/subprocess_host.expected"
printf 'HTTP/1.0 200 OK\n' >"$work/net_http.expected"
python3 wasm/examples/net_api.py 127.0.0.1 "$port" /sub/ >"$work/net_api.expected"
python3 wasm/examples/net_urllib.py 127.0.0.1 "$port" >"$work/net_urllib.expected"

for target in $targets; do
  for backend in wasmfx asyncify; do
    for name in hello fibers records union_bytes text_parts; do
      check "$target $backend $name" "$work/$name.expected" "$target" "$backend" "wasm/examples/$name.py"
    done
    check "$target $backend unsupported" wasm/examples/unsupported.wasi.txt "$target" "$backend" wasm/examples/unsupported.py
    if [ "$target" = wasm32-wasip1-threads ]; then
      check "$target $backend threads" "$work/threads.expected" "$target" "$backend" wasm/examples/threads.py
      check "$target $backend futures" "$work/futures.expected" "$target" "$backend" wasm/examples/futures.py
    fi
    if [ "$target" = wasm32-wasip2 ]; then
      check "$target $backend net_tcp" "$work/net_tcp.expected" "$target" "$backend" wasm/examples/net_tcp.py
      # Only the status line: the byte count depends on the server's headers.
      IMRE_WASI_TARGET=$target wasm/hello.sh "$backend" wasm/examples/net_http.py localhost "$port" / 2>/dev/null |
        head -1 >"$work/http.out"
      if diff -q "$work/net_http.expected" "$work/http.out" >/dev/null; then echo "PASS $target $backend net_http"; else
        echo "FAIL $target $backend net_http: $(cat "$work/http.out")"; failures=$((failures + 1)); fi
      check "$target $backend net_api" "$work/net_api.expected" "$target" "$backend" \
        wasm/examples/net_api.py 127.0.0.1 "$port" /sub/
      check "$target $backend net_urllib" "$work/net_urllib.expected" "$target" "$backend" \
        wasm/examples/net_urllib.py 127.0.0.1 "$port"
      # subprocess over imre:host/process (wasm/PROCESS.md), with imre-host
      # allowing processes, then refusing them (spawn fails with ENOSYS).
      IMRE_HOST_PROCESS=allow check "$target $backend subprocess_host" "$work/subprocess_host.expected" \
        "$target" "$backend" wasm/examples/subprocess_host.py
      IMRE_HOST_PROCESS=deny check "$target $backend unsupported (host denies)" wasm/examples/unsupported.wasi.txt \
        "$target" "$backend" wasm/examples/unsupported.py
    fi
  done
done
echo "failures: $failures"
exit $((failures > 0))
