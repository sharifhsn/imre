#!/usr/bin/env bash
# Build imre-host, the wasmtime 48 embedder, into $CARGO_TARGET_DIR/host.
set -euo pipefail
cd "$(dirname "$0")"
. ../env.sh
CARGO_TARGET_DIR=$CARGO_TARGET_DIR/host "$CARGO" build --release
