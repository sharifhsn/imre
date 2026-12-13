#!/bin/bash
# Regenerate the pre-indexed typeshed blob that ty_python_core embeds (TY_PREINDEX_BLOB, set in
# .cargo/config.toml). The blob holds ty's semantic index for the vendored stubs every Imre build
# reads, for Python 3.14 on Linux. ty checks each entry's version, platform and stub-text hash on
# load and indexes from source on any mismatch, so a stale blob is slower, never wrong.
#
# Usage: tools/preindex-blob.sh   (run after moving the ruff pin; commit the new blob)
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
rev=$(sed -n 's/^ty_python_core = { git = "\([^"]*\)", rev = "\([0-9a-f]*\)" }$/\1 \2/p' "$root/Cargo.toml")
url=${rev% *}; rev=${rev#* }
[ -n "$rev" ] || { echo "no git pin for ty_python_core in Cargo.toml" >&2; exit 1; }
cache=${XDG_CACHE_HOME:-$HOME/.cache}/imre-preindex
src=$cache/ruff-$rev
if [ ! -d "$src" ]; then
  git clone --quiet --filter=blob:none --no-checkout "$url" "$src.tmp"
  git -C "$src.tmp" checkout --quiet "$rev"
  mv "$src.tmp" "$src"
fi
# The generator must not embed an old blob of its own.
(cd "$src" && env -u TY_PREINDEX_BLOB CARGO_TARGET_DIR="$cache/target" \
  CARGO_PROFILE_RELEASE_DEBUG=0 cargo build --release --quiet -p ty_python_core --example index_bench)
stubs=(stdlib/builtins.pyi stdlib/typing.pyi stdlib/typing_extensions.pyi stdlib/sys/__init__.pyi
       stdlib/types.pyi stdlib/_typeshed/__init__.pyi stdlib/_collections_abc.pyi stdlib/abc.pyi
       stdlib/collections/abc.pyi stdlib/enum.pyi stdlib/_io.pyi stdlib/io.pyi stdlib/os/__init__.pyi)
out=$root/crates/imre-compiler/preindex/ty-py314-linux.blob
mkdir -p "$(dirname "$out")"
"$cache/target/release/examples/index_bench" gen "$out" "${stubs[@]}" --py 3.14
ls -l "$out"
