# Shared WASI settings for every imre-wasi check. Source it: `. wasm/env.sh`.
export WASI_SDK=${WASI_SDK:-$HOME/.local/opt/wasi-sdk-34.0-x86_64-linux}
export WASMTIME=${WASMTIME:-$HOME/.local/opt/wasmtime-v48.0.11-x86_64-linux/wasmtime}
export BINARYEN=${BINARYEN:-$HOME/.local/opt/binaryen-version_134.a/bin}
# IMRE_WASI_TARGET picks the WASI version: wasm32-wasip1 (a core module) or
# wasm32-wasip2 (a WASI 0.2 component, with sockets).
export IMRE_WASI_TARGET=${IMRE_WASI_TARGET:-wasm32-wasip1}
export WASM_TOOLS=${WASM_TOOLS:-$HOME/.local/opt/wasm-tools/bin/wasm-tools}
for t in wasm32_wasip1 wasm32_wasip2 wasm32_wasip1_threads; do
  export CC_$t="$WASI_SDK/bin/clang"
  export AR_$t="$WASI_SDK/bin/llvm-ar"
  export CFLAGS_$t="--sysroot=$WASI_SDK/share/wasi-sysroot -D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_PROCESS_CLOCKS"
done
export CARGO=${CARGO:-/home/lain/.local/bin/cargo}
# Aster budget (AGENTS.md): at most two compiler jobs; target dir under /home.
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/target}
# The wasm32 runtime uses std's unstable `wasi_ext` (Metadata dev/ino/nlink).
# Ohm, Aster's Rust toolchain, ships std for wasm32-wasip1, wasm32-wasip2 and
# wasm32-wasip1-threads and allows it; scripts pass +$WASI_TOOLCHAIN to cargo
# for every wasm32 build. Elsewhere a nightly with those targets works, e.g.
#   rustup toolchain install nightly-2026-12-01 --profile minimal --target wasm32-wasip1 --target wasm32-wasip2 --target wasm32-wasip1-threads
#   WASI_TOOLCHAIN=nightly-2026-12-01 wasm/test.sh
# wasm32-wasip2 also needs wasm-tools (component new):
#   cargo install wasm-tools --locked --root ~/.local/opt/wasm-tools
export WASI_TOOLCHAIN=${WASI_TOOLCHAIN:-ohm}
# The wasmtime 48 embedder (wasm/host) that runs wasm32-wasip1-threads modules.
export IMRE_HOST=${IMRE_HOST:-$CARGO_TARGET_DIR/host/release/imre-host}
