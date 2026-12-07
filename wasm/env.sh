# Shared WASI settings for every imre-wasi check. Source it: `. wasm/env.sh`.
export WASI_SDK=${WASI_SDK:-$HOME/.local/opt/wasi-sdk-34.0-x86_64-linux}
export WASMTIME=${WASMTIME:-$HOME/.local/opt/wasmtime-v48.0.11-x86_64-linux/wasmtime}
export BINARYEN=${BINARYEN:-$HOME/.local/opt/binaryen-version_134.a/bin}
export CC_wasm32_wasip1="$WASI_SDK/bin/clang"
export AR_wasm32_wasip1="$WASI_SDK/bin/llvm-ar"
export CFLAGS_wasm32_wasip1="--sysroot=$WASI_SDK/share/wasi-sysroot -D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_PROCESS_CLOCKS"
export CARGO=${CARGO:-/home/lain/.local/bin/cargo}
# Aster budget (AGENTS.md): at most two compiler jobs; target dir under /home.
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$(dirname "${BASH_SOURCE[0]}")/../target}
# The WASI runtime uses std's unstable `wasi_ext` (Metadata dev/ino/nlink); the
# pinned stable toolchain accepts it only with RUSTC_BOOTSTRAP. Native unaffected.
export RUSTC_BOOTSTRAP=1
