# Reproduce the audit

Run from the private audit revision on Linux. The measured host used
CPython 3.14.5, Rust/Cargo 1.100.1 with a per-process override, a dev
compiler, the same release runtime for both paired compilers and Clang
18.1.8 with compiler-rt. No tracked toolchain file changed. Use the
benchmark's pinned interpreter build to reproduce binary hashes.
Choose allowed CPU IDs. Keep the work directory outside the checkout.

I reused the pre-audit dev compiler from `30a57041`. All 772 compared
inputs in `crates/`, `stdlib/`, the Cargo manifests and lockfile and the
toolchain file matched the performance checkpoint byte for byte.
The audit fixes touch 12 compiler files, including a new file. None of
305 runtime files changed. The saved earlier batches predate the header
fields for the Clang binary digest and sanitizer options.

## Saved evidence

```bash
set -euo pipefail
python=$(command -v python3.14)
clang=$(command -v clang-18)
work=$(mktemp -d)
mkdir "$work"/{wheels,stdlib,before,old,new}
evidence=docs/generalization
"$python" -IB tests/generalization_report.py "$evidence"/{before,after}.jsonl \
  | cmp - "$evidence/results.md"
"$python" -m pip download --no-deps --only-binary=:all: --platform any --abi none \
  --dest "$work/wheels" more-itertools==10.8.0 boltons==25.0.0 iniconfig==2.1.0 \
  click==8.5.1 black==26.12.0
"$python" -IB tests/generalization_scan.py --wheels "$work/wheels" \
  | cmp - "$evidence/scan.json"
```

The last command uses only the two local integration trees. In this
source-only environment I obtained and checked the private trees and
blobs via the authenticated repository connector. I replayed the screen
with `--snapshot` pointing to an export of `f676baf9`. That replay
checks the current-side Git object IDs and uses the saved line mask.
The Git-backed command also recomputes the mask from the old blobs.
The scanner includes comments and tests, counts a trimmed spelling
only when absent in the older file and does no semantic parsing of Rust.

## Fresh differential run

```bash
before=f676baf9fe1a2e7ca3d0637a1569d6a2313b2040
prior=ec238654687d0dec4f8216b8183bb168df39c17b
git archive "$before" | tar -x -C "$work/before"
git archive "$prior" | tar -x -C "$work/old"
git archive HEAD | tar -x -C "$work/new"
export RUSTUP_TOOLCHAIN=1.100.1 CARGO_PROFILE_DEV_DEBUG=0 MALLOC_ARENA_MAX=2
for revision in before new old
do
  (
    cd "$work/$revision"
    export CARGO_TARGET_DIR="$PWD/target"
    cargo fetch --locked
    CARGO_INCREMENTAL=1 cargo build -j 1 --locked --offline -p imre-compiler
    if [ "$revision" != before ]
    then
      CARGO_INCREMENTAL=0 cargo build -j 1 --locked --offline --release -p imre-runtime
    fi
  )
done
stdlib=$("$python" -IB -c 'import sysconfig; print(sysconfig.get_path("stdlib"))')
cp "$stdlib"/{token,tokenize}.py "$work/stdlib/"
compiler="$work/new/target/debug/imre"
runtime="$work/new/target/release/libimre_runtime.a"
audit=(nice -n 12 taskset -c 4 "$python" -IBu tests/generalization.py
  --wheels "$work/wheels" --stdlib-dir "$work/stdlib" --clang "$clang" --runtime "$runtime")
rc=0
"${audit[@]}" --compiler "$work/before/target/debug/imre" \
  --results "$work/before.jsonl" --modes O0 O3 asan || rc=$?
test "$rc" = 1
"${audit[@]}" --compiler "$compiler" --results "$work/after.jsonl" \
  --modes O0 O3 allO3 asan
"$python" -IB tests/generalization_report.py "$work"/{before,after}.jsonl \
  | cmp - "$evidence/results.md"
```

The earlier compiler is expected to fail the current contracts. Its saved
results combine nine exploratory batches. Early contract labels
record initial hypotheses. The report compares actual results and uses
the final contract to classify refusals. The initial runner did not emit
module and data digests. I backfilled them by checking the preserved
original inputs against the final definitions byte for byte. The report
requires the same 183 entry digests, 40 supporting files, 28
data files, wheel pins and Python observations. Each CPython and native invocation gets a fresh
working directory, empty stdin, C.UTF-8, UTC and the same fixture
contents. Python imports from the entry and extracted wheel trees with
`-BSP` and `PYTHONHASHSEED=0`. Hex strings preserve stdout and stderr.
A native match reuses the complete Python observation.
A mismatch includes its own result. The paired report expects only
stdout to differ, and requires a difference in every pre-audit native
mode for an affected case. Crashes, missing runs, ambiguous mixtures of
success and failure or a new stderr message require separate review.
A rejection has a clipped diagnostic
with temporary path prefixes replaced. Python exceptions in these cases
are caught and printed by the program where their type or message matters.

Both `imre check` and `imre check --reachable-only` run on each input.
The runner builds uncached executables only for accepted programs.
`allO3` adds `--all-definitions` where full checking passed. ASan uses
O0 with `detect_leaks=0:halt_on_error=1`. It does not instrument the Rust
archive. The separate [performance baseline](../../benchmarks/diagnostic_report/BASELINE.md)
records the leak-check limitations. The suite's exit status indicates
whether the recorded contracts held. A valid program tagged `gap` is
expected to be refused until its missing feature is implemented.

## Regression gates

```bash
args=(--compiler "$compiler" --runtime "$runtime" --clang "$clang")
"$python" -IB tests/real_cli.py "${args[@]}" --opt-level 0 tokenize
"$python" -IB tests/real_cli.py "${args[@]}" --opt-level 0 --plain-native tokenize
"$python" -IB tests/real_cli.py "${args[@]}" --opt-level 3 tokenize
ASAN_OPTIONS=detect_leaks=0:halt_on_error=1 "$python" -IB tests/real_cli.py "${args[@]}" --sanitize tokenize
"$python" -IB tests/classes.py "${args[@]}"
"$python" -IB tests/exceptions.py "${args[@]}"
"$python" -IB tests/declaration_imports.py "${args[@]}"
dir=benchmarks/diagnostic_report
out="$work/report"
"$python" -IB "$dir/prepare.py" "$out" --wheels "$work/wheels" --pages 3200
"$python" -IBu "$dir/run.py" "$out" "${args[@]}" --cpu 2 --trials 1 \
  --previous-compiler "$work/old/target/debug/imre" \
  --previous-runtime "$work/old/target/release/libimre_runtime.a" \
  reference build gate sanitize lifecycle
"$python" -IB tests/generalization_canary.py "$out" "$work/after.jsonl" \
  > "$work/canary.json"
```

The actual canary run reused the prepared inputs and verified both the
manifest and the independent row audit against the pinned data. The
canary comparison checks the file hashes, gate matrix, actual binaries,
weak-key counters and sanitizer outcomes. Binary digests also depend on
build locations. Add `--original-tools` when reusing the same pre-collector
binaries and interpreter as the performance run. No performance samples
were added to that baseline.

## Intermediate counterexample

`intermediate.jsonl` records two programs on the first audit
build, before the `immediate_constructor_input` fix. This compiler
was never published. To repeat this isolated comparison from the
private audit commit, restore only the earlier implementation of this
one function in a disposable export, rebuild and use the same audit
command with `--only ctor_renamed ctor_reused` and all four native
modes. The intermediate build printed two populated lists for
`ctor_reused`. CPython printed an empty second list. Only the initial
and final compilers contribute to the paired counts.

```bash
mkdir "$work/intermediate"
git archive HEAD | tar -x -C "$work/intermediate"
"$python" -IB - "$work" <<'PY'
from pathlib import Path
import sys

root = Path(sys.argv[1])
part = Path("crates/imre-compiler/src/frontend/records.rs")
target = root / "intermediate" / part
current = target.read_text()
prior = (root / "before" / part).read_text()


def block(s):
    first = s.index("    fn immediate_constructor_input(")
    return s[first:s.index("    /// A generated constructor immediately", first)]


assert current.count(block(current)) == 1
target.write_text(current.replace(block(current), block(prior)))
PY
(
  cd "$work/intermediate"
  CARGO_TARGET_DIR="$PWD/target" CARGO_INCREMENTAL=1 cargo build -j 1 --locked --offline -p imre-compiler
)
rc=0
"${audit[@]}" --compiler "$work/intermediate/target/debug/imre" \
  --results "$work/intermediate.jsonl" --only ctor_renamed ctor_reused \
  --modes O0 O3 allO3 asan || rc=$?
test "$rc" = 1
```
