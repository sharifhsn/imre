#!/usr/bin/env bash
# Compile a Python program with Imre for WASI and run it under wasmtime.
# usage: wasm/hello.sh [wasmfx|asyncify] [program.py] [program args...]
# IMRE_WASI_TARGET=wasm32-wasip1 (default) builds a core module;
# IMRE_WASI_TARGET=wasm32-wasip2 builds a WASI 0.2 component with sockets;
# IMRE_WASI_TARGET=wasm32-wasip1-threads builds a wasi-threads core module.
# IMRE_HOST_PROCESS=allow|deny (wasm32-wasip2 only) builds the runtime with
# subprocess support over imre:host/process and runs under imre-host, with or
# without --allow-process.
# Builds the native compiler and the runtime for that target (release) first.
set -euo pipefail
cd "$(dirname "$0")/.."
. wasm/env.sh
backend=${1:-wasmfx}
source=${2:-wasm/examples/hello.py}
shift $(($# < 2 ? $# : 2))
target=$IMRE_WASI_TARGET
out=wasm/build/$target
mkdir -p "$out"
name=$(basename "$source" .py)

# The runtime is built with the release profile. IMRE_WASM_PROFILE picks
# another Cargo profile: wasm-small (opt-level z: smaller, slower), or debug
# for Rust's debug checks (misaligned pointers, overflow).
profile=${IMRE_WASM_PROFILE:-release}
case $profile in
release) profile_flag=--release ;;
debug) profile_flag= ;;
*) profile_flag="--profile $profile" ;;
esac
"$CARGO" build --release -p imre-compiler
runtime_target_dir=$CARGO_TARGET_DIR
runtime_features=()
if [ -n "${IMRE_HOST_PROCESS:-}" ]; then
  [ "$target" = wasm32-wasip2 ] || { echo "IMRE_HOST_PROCESS needs wasm32-wasip2" >&2; exit 2; }
  # A separate target dir, so switching does not rebuild the default runtime.
  runtime_target_dir=$CARGO_TARGET_DIR/host-process
  runtime_features=(--features host-process)
fi
CARGO_TARGET_DIR=$runtime_target_dir "$CARGO" +"$WASI_TOOLCHAIN" build $profile_flag -p imre-runtime --target "$target" "${runtime_features[@]}"
runtime=$runtime_target_dir/$target/$profile/libimre_runtime.a
# wasi-threads: every thread instantiates the module again, so the memory is
# imported (one SharedMemory for all of them) rather than defined. Shared
# memory cannot grow past its declared maximum, which defaults to the initial
# size: give it the full 4 GiB.
link_extra=()
# IMRE_EXTENSION_PATH: a directory of Python packages the program imports
# (passed to imre build --extension-path).
[ -n "${IMRE_EXTENSION_PATH:-}" ] && link_extra+=(--extension-path "$IMRE_EXTENSION_PATH")
[ "$target" = wasm32-wasip1-threads ] && link_extra+=(-C link-arg=-Wl,--max-memory=4294967296
  -C link-arg=-Wl,--import-memory -C link-arg=-Wl,--export-memory)

# The compiler emits target-independent IR; the wasi-sdk clang compiles it
# for wasm32 and links the runtime and wasi-libc into a core module (for
# wasm32-wasip2 too: the component is made after the fiber backend is merged).
"$CARGO_TARGET_DIR/release/imre" build "$source" -o "$out/$name.main.wasm" \
  --target "$target" --clang "$WASI_SDK/bin/clang" --runtime "$runtime" \
  -C "link-arg=--sysroot=$WASI_SDK/share/wasi-sysroot" \
  -C link-arg=-lwasi-emulated-signal \
  -C link-arg=-lwasi-emulated-process-clocks \
  -C link-arg=-lwasi-emulated-getpid \
  -C link-arg=-lwasi-emulated-mman "${link_extra[@]}"

run=("$WASMTIME" run -C cache=n --dir .)
case $backend in
wasmfx)
  F="--enable-stack-switching --enable-reference-types --enable-gc --enable-multimemory --enable-exception-handling --enable-bulk-memory --enable-sign-ext --enable-mutable-globals --enable-nontrapping-float-to-int --enable-multivalue --enable-tail-call --enable-extended-const"
  "$BINARYEN/wasm-as" $F wasm/fiber/wasmfx/imre_fiber.wat -o "$out/imre_fiber_ss.wasm"
  "$BINARYEN/wasm-merge" -g $F "$out/$name.main.wasm" imre_main "$out/imre_fiber_ss.wasm" imre_fiber -o "$out/$name.wasm"
  run+=(-W stack-switching=y,function-references=y,exceptions=y,gc=y,multi-memory=y)
  ;;
asyncify)
  MAIN_WASM="$out/$name.main.wasm" wasm/fiber/asyncify/build.sh "$out/$name.wasm"
  ;;
*) echo "unknown backend $backend" >&2; exit 2 ;;
esac

case $target in
wasm32-wasip1) ;;
wasm32-wasip1-threads)
  # Wasmtime dropped wasi-threads after 46; imre-host (wasm/host) provides
  # thread-spawn on wasmtime 48 and enables every feature both backends need.
  [ -x "$IMRE_HOST" ] || wasm/host/build.sh
  run=("$IMRE_HOST" --dir .)
  ;;
*)
  # wasi-libc's wasm32-wasip2 build imports WASI 0.2 interfaces directly and
  # embeds their types, so no adapter is needed.
  # Keep the merged core module ($name.core.wasm) for wasm-opt and size work.
  mv "$out/$name.wasm" "$out/$name.core.wasm"
  "$WASM_TOOLS" component new "$out/$name.core.wasm" -o "$out/$name.wasm" --skip-validation
  run+=(-S inherit-network=y,allow-ip-name-lookup=y)
  case ${IMRE_HOST_PROCESS:-} in
  '') ;;
  allow|deny)
    [ -x "$IMRE_HOST" ] || wasm/host/build.sh
    run=("$IMRE_HOST" --dir . --network)
    [ "$IMRE_HOST_PROCESS" = allow ] && run+=(--allow-process)
    ;;
  *) echo "IMRE_HOST_PROCESS is allow or deny" >&2; exit 2 ;;
  esac
  ;;
esac
"${run[@]}" "$out/$name.wasm" "$@"
