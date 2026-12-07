#!/usr/bin/env bash
# Payload size and cold start: Imre (compiled wasm) vs Pyodide, plus the size
# of CPython's official WASI build. Reproduces every number in wasm/SIZE.md.
#
# usage: wasm/bench/bench.sh            (RUNS=7 by default)
# needs: node, hyperfine, gh (CPython WASI download), npm (pack only), the
#        tools in wasm/env.sh. Downloads go to wasm/bench/cache/ (gitignored);
#        npm packages are fetched with `npm pack`, so no install scripts run.
set -euo pipefail
cd "$(dirname "$0")/../.."
. wasm/env.sh
PYODIDE_VERSION=314.0.8
CPYTHON_WASI=3.15.2 # github.com/brettcannon/cpython-wasi-build, wasi-sdk 33 build
RUNS=${RUNS:-7}
programs="hello fibers records"
cache=wasm/bench/cache
out=wasm/bench/out
rm -rf "$out"
mkdir -p "$cache" "$out"
FEATURES="--enable-stack-switching --enable-reference-types --enable-gc --enable-multimemory --enable-exception-handling --enable-bulk-memory --enable-sign-ext --enable-mutable-globals --enable-nontrapping-float-to-int --enable-multivalue --enable-tail-call --enable-extended-const"
WASMFX_RUN=(-W stack-switching=y,function-references=y,exceptions=y,gc=y,multi-memory=y)

# --- downloads -------------------------------------------------------------
P=$cache/pyodide-$PYODIDE_VERSION/pkg/package
if [ ! -f "$P/pyodide.asm.wasm" ]; then
  mkdir -p "$cache/pyodide-$PYODIDE_VERSION/pkg"
  (cd "$cache/pyodide-$PYODIDE_VERSION" && npm pack "pyodide@$PYODIDE_VERSION" --silent >/dev/null &&
    tar -xzf "pyodide-$PYODIDE_VERSION.tgz" -C pkg && rm "pyodide-$PYODIDE_VERSION.tgz")
fi
C=$cache/cpython-wasi-$CPYTHON_WASI/x
if [ ! -f "$C/python.wasm" ]; then
  mkdir -p "$C"
  zip=python-$CPYTHON_WASI-wasi_sdk-33.zip
  gh release download "v$CPYTHON_WASI" -R brettcannon/cpython-wasi-build -p "$zip" -D "$cache/cpython-wasi-$CPYTHON_WASI"
  python3 -I -c "import sys, zipfile; zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])" "$cache/cpython-wasi-$CPYTHON_WASI/$zip" "$C"
  rm "$cache/cpython-wasi-$CPYTHON_WASI/$zip"
fi

sizes() { node wasm/bench/compress.mjs "$@"; }
same() { # same <label> <output file> <program>: compare with CPython
  if python3 "wasm/examples/$3.py" | diff -q - "$2" >/dev/null; then
    echo "$1 same-as-CPython"
  else
    echo "$1 DIFFERENT"
  fi >>"$out/outputs.txt"
}

# --- Imre ------------------------------------------------------------------
for p in $programs; do
  python3 "wasm/examples/$p.py" >"$out/cpython-$p.txt"
  for b in wasmfx asyncify; do
    wasm/hello.sh "$b" "wasm/examples/$p.py" >"$out/imre-$b-$p.log" 2>&1
    cp "wasm/build/$p.wasm" "$out/imre-$b-$p.wasm"
    "$BINARYEN/wasm-opt" $FEATURES -Oz --strip-debug --strip-producers \
      "$out/imre-$b-$p.wasm" -o "$out/imre-$b-$p.oz.wasm"
    run=("$WASMTIME" run -C cache=n --dir .)
    [ "$b" = wasmfx ] && run+=("${WASMFX_RUN[@]}")
    "${run[@]}" "$out/imre-$b-$p.oz.wasm" >"$out/imre-$b-$p.oz.txt"
    same "imre-$b-$p (-Oz)" "$out/imre-$b-$p.oz.txt" "$p"
    sizes "$out/imre-$b-$p.wasm" "$out/imre-$b-$p.oz.wasm" >"$out/imre-$b-$p.sizes"
    python3 wasm/bench/wasm_sizes.py "$out/imre-$b-$p.wasm" >"$out/imre-$b-$p.breakdown"
    hyperfine -N --runs "$RUNS" --warmup 1 --export-json "$out/start-imre-$b-$p.json" \
      "${run[*]} $out/imre-$b-$p.oz.wasm" >/dev/null
  done
  rm -f wasm/build/*.wasm
done

# --- Pyodide ---------------------------------------------------------------
pyfiles=("$P/pyodide.asm.wasm" "$P/pyodide.asm.mjs" "$P/pyodide.mjs" "$P/pyodide-lock.json" "$P/python_stdlib.zip")
sizes "${pyfiles[@]}" >"$out/pyodide.sizes"
for p in $programs; do
  node --experimental-wasm-jspi wasm/bench/pyodide_run.mjs "$(realpath "$P")" "wasm/examples/$p.py" \
    >"$out/pyodide-$p.txt" 2>"$out/pyodide-$p.err"
  same "pyodide-$p" "$out/pyodide-$p.txt" "$p"
  hyperfine -N --runs "$RUNS" --warmup 1 --export-json "$out/start-pyodide-$p.json" \
    "node --experimental-wasm-jspi wasm/bench/pyodide_run.mjs $(realpath "$P") wasm/examples/$p.py" >/dev/null
done

# --- CPython WASI (size only) -----------------------------------------------
tar -cf "$out/cpython-lib.tar" -C "$C" lib
sizes "$C/python.wasm" "$out/cpython-lib.tar" >"$out/cpython-wasi.sizes"
rm "$out/cpython-lib.tar"

python3 wasm/bench/report.py "$out" "$PYODIDE_VERSION" "$CPYTHON_WASI" | tee "$out/report.md"
