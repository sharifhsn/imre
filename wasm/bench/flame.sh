#!/usr/bin/env bash
# Flamegraph of a WASM program under wasmtime: perf samples the process and
# wasmtime's --profile=perfmap names the guest functions.
# usage: wasm/bench/flame.sh OUT.svg [--title TEXT] [--repeat N] [--names CORE.wasm] -- [wasmtime run flags...] MODULE [program args...]
# Paths are taken relative to the caller's directory. Pass a module
# precompiled with `wasmtime compile` (plus --allow-precompiled) so the
# profile shows the program, not Cranelift; --repeat runs it N times under one
# perf session for enough samples from a short workload. wasmtime names a
# component's guest functions by index only; --names takes the names from the
# merged core module (linked with -C strip=none) instead.
# Needs perf (kernel.perf_event_paranoid <= 1) and inferno (cargo install inferno).
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
. "$repo/wasm/env.sh"
out=$(realpath -m "$1"); shift
title=${out##*/}
repeat=1
names=
while [ $# -gt 0 ]; do
  case $1 in
  --title) title=$2; shift 2 ;;
  --repeat) repeat=$2; shift 2 ;;
  --names) names=$(realpath "$2"); shift 2 ;;
  --) shift; break ;;
  *) break ;;
  esac
done
INFERNO=${INFERNO:-$HOME/.cargo/bin}
data=$(mktemp "$repo/target/flame.XXXXXX.data")
trap 'rm -f "$data"' EXIT
FEATURES=(-W stack-switching=y,function-references=y,exceptions=y,gc=y,multi-memory=y)
perf record -q -F 4999 -g -o "$data" -- bash -c '
  n=$1; shift
  for _ in $(seq "$n"); do "$@" >/dev/null; done' flame "$repeat" \
  "$WASMTIME" run -C cache=n --profile=perfmap "${FEATURES[@]}" "$@"
mkdir -p "$(dirname "$out")"
rename() { if [ -n "$names" ]; then python3 "$repo/wasm/bench/wasm_names.py" "$names"; else cat; fi; }
perf script -i "$data" 2>/dev/null | "$INFERNO/inferno-collapse-perf" | rename |
  "$INFERNO/inferno-flamegraph" --title "$title" >"$out"
echo "wrote $out"
