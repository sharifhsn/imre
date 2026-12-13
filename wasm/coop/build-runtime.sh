#!/usr/bin/env bash
# Build imre-runtime for wasm32-wasip3 against wasi-sdk 34's
# experimental-coop-threads sysroot. Ohm ships no std for wasip3, so this
# rebuilds std with -Zbuild-std: a heavy build, run it through Metro
# (~/.local/bin/cargo queues it) and only on a quiet, cool host.
# usage: wasm/coop/build-runtime.sh   (prints the .a path)
set -euo pipefail
cd "$(dirname "$0")/../.."
. wasm/env.sh
unset CARGO_BUILD_JOBS # Metro's default job count (host/METRO.md)
target=wasm32-wasip3
sysroot=$WASI_SDK/share/wasi-sysroot/experimental-coop-threads
export CC_wasm32_wasip3="$WASI_SDK/bin/clang"
export AR_wasm32_wasip3="$WASI_SDK/bin/llvm-ar"
export CFLAGS_wasm32_wasip3="--sysroot=$sysroot -pthread -D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_PROCESS_CLOCKS"
# getrandom 0.3 knows only WASI 0.1/0.2: use the runtime's getentropy hook.
export CARGO_TARGET_WASM32_WASIP3_RUSTFLAGS='--cfg getrandom_backend="custom"'
dir=$CARGO_TARGET_DIR/coop-runtime
CARGO_TARGET_DIR=$dir "$CARGO" +"$WASI_TOOLCHAIN" build --release -p imre-runtime --target $target \
  -Zbuild-std=std,panic_abort
echo "$dir/$target/release/libimre_runtime.a"
