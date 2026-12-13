#!/usr/bin/env bash
# Assemble the M1 page in wasm/mnist/web/dist: the infer.py component
# transpiled by jco, the browser WASI shims, and the weights and digits.
# usage: wasm/mnist/web/build.sh COMPONENT.wasm DATADIR
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
component=$1 data=$2
dist=$here/dist
rm -rf "$dist" && mkdir -p "$dist/component" "$dist/data"
(cd "$here" && npx --no-install jco transpile "$component" -o "$dist/component" --name infer --no-nodejs-compat --no-typescript -q)
cp -r "$here/node_modules/@bytecodealliance/preview2-shim/dist/browser" "$dist/shim"
cp "$here/index.html" "$here/main.js" "$dist/"
cp "$data/mnist.safetensors" "$data/digits.u8" "$data/labels.u8" "$dist/data/"
du -sh "$dist"/component/*.wasm
