# Diagnostic report canary

[Measured baseline](BASELINE.md) · [Measurement tables](TABLES.md) · [Raw evidence](evidence/)

This is a deterministic application benchmark of native Python semantics.
It reads 102,400 UTF-8 diagnostics in 3,200 batches, parses typed fields,
normalizes whitespace, masks synthetic markers and computes weights via
two nested captures and an indirect callback. It builds slotted records,
a child list and an integer-keyed index, checks identity, deduplicates
numbers, counts teams in insertion order, generates heterogeneous tuple
data and iterates over display rows. It wraps Unicode and ANSI titles,
uses a weak-key width cache on a new StringIO per batch and writes a
report to a real file. Every run checks the full output and aggregate
counts. Source, generated inputs and outputs have pinned digests.

## What runs

The reference environment unpacks all Python modules from the verified
Click 8.5.1 wheel. A second environment contains its entire
`click/_textwrap.py`, the original ANSI pattern and width functions,
the hidden marker constant and `_mask_hidden_input`, and the original
`iter_rows` and `wrap_text` function bodies with their needed imports.
[prepare.py](prepare.py) uses source slices and the same checks as the
[real CLI suite](../../tests/real_cli.py). No behavior is reimplemented
in the component package. The reference step requires identical results
with both import graphs. All timed runs use the component graph. Column
padding in the application uses explicit string repetition.

This measures specific library code and a synthetic application. It
excludes Click registration, prompt I/O and the full CLI import graph.
It does not run Black, a terminal, the full Python stdlib or a workload
drawn from private user data. The [CLI work order](../../docs/real-cli.md)
tracks the remaining independent gates.

## Ownership experiment

`tracked` always has a cycle-capable type. For linked batches all 32
children point strongly to their batch, which owns them both through
the list and through the index. At 0% the tracking machinery is present
and the back links are absent. Densities 25% and 100% link 800 and
3,200 batches. The deterministic predicate is `page * 37 % 100 < density`.

`control` changes only the optional parent annotation and the target
of the assignment to the already allocated per-batch descriptor. Both
variants allocate that descriptor, read the same owner name, store
the same number of links and compute the same results. The control
uses one extra descriptor lookup per linked child and retains fewer
objects per externally held child. This is an acyclic comparison that
also runs on the immediately preceding compiler without the collector.
Its 0% form performs no back-link assignments.

Every 29 batches the workload saves a single child from one batch, the
entire list from the next and the index from the third. These independent
external roots are checked after the input closes. Other batches fall
out of scope. The final boundary is after all these roots have gone.
Each of the three root kinds occurs 111 times in the pinned workload.

## Reproduce on Linux

Run from a private checkout containing these benchmark files and both
commits in the same integration history. Use CPython 3.14.5, Rust
1.100.1, Clang 18.1.8 with compiler-rt, GNU binutils including gprofng
2.44, a C linker with `--wrap`, procfs and an allowed CPU. The Rust
toolchain override matches this experiment without changing the repo's
toolchain file. Keep the workspace outside the checkout and choose
a fresh directory each time. The build paths below can also point at
existing verified outputs of the same revisions.

```bash
set -euo pipefail
dir="$PWD/benchmarks/diagnostic_report"
workspace=$(mktemp -d)
python=$(command -v python3.14)
clang=$(command -v clang-18)
cpu=2
mkdir "$workspace"/{old,new,wheels}
git archive ec238654687d0dec4f8216b8183bb168df39c17b | tar -x -C "$workspace/old"
git archive 30a57041e4f3df2d6eda0175a22f242f9ce757d5 | tar -x -C "$workspace/new"
export RUSTUP_TOOLCHAIN=1.100.1 CARGO_PROFILE_DEV_DEBUG=0 MALLOC_ARENA_MAX=2
for revision in new old
do
  (
    cd "$workspace/$revision"
    export CARGO_TARGET_DIR="$PWD/target"
    cargo fetch --locked
    if [ "$revision" = new ]
    then
      CARGO_INCREMENTAL=1 cargo build --locked --offline -j 1 --workspace
    else
      CARGO_INCREMENTAL=1 cargo build --locked --offline -j 1 -p imre-compiler
    fi
    CARGO_INCREMENTAL=0 cargo build --locked --offline -j 1 --release -p imre-runtime
  )
done
# Alternatively use a wheelhouse containing the exact pinned wheel.
"$python" -m pip download --only-binary=:all: --no-deps --dest "$workspace/wheels" click==8.5.1
out="$workspace/work"
"$python" -IB "$dir/prepare.py" "$out" --wheels "$workspace/wheels" --pages 3200
runner=("$python" -IBu "$dir/run.py" "$out" --cpu "$cpu" --clang "$clang"
  --compiler "$workspace/new/target/debug/imre"
  --runtime "$workspace/new/target/release/libimre_runtime.a"
  --previous-compiler "$workspace/old/target/debug/imre"
  --previous-runtime "$workspace/old/target/release/libimre_runtime.a")
"${runner[@]}" reference build gate lifecycle
"${runner[@]}" sanitize
"$python" -IB "$dir/audit.py" "$out" > "$out/results/audit.json"
"$python" -IB "$dir/leak.py" "$out" --cpu "$cpu"
"${runner[@]}" measure
"${runner[@]}" counters
"${runner[@]}" --profile-passes 40 profile
"${runner[@]}" --memory-passes 16 memory
"${runner[@]}" repeat
"$python" -IB "$dir/analyze.py" "$out/results" > "$workspace/tables.md"
"$python" -IB "$dir/plot.py" "$out/results" > "$workspace/report.svg"
```

The first default comparison needs 24 different executable or interpreter
configurations, one excluded warmup per configuration, and 24 measured
rounds. Run steps once per working directory. Each creates its own new
evidence files and stops on a failed check. The CPU number can be changed
for the host. Do not use Python optimization flags because the application
uses assertions.

[Valgrind diagnostics](valgrind.py) are optional and run separately after
the timings. Install Valgrind with callgrind_annotate and compatible loader
debug symbols. Use the same working directory, Python and CPU as the
timed series. The driver checks the build and reference hashes, runs five
Callgrind and six Memcheck processes in sequence and validates each output.
It records exit 40 for Memcheck errors, including possible losses. It
finishes the diagnostic matrix and returns status 1 when there are such
findings. Inspect the logs before interpreting the tables.

```bash
"$python" -IBu "$dir/valgrind.py" "$out" --cpu "$cpu"
"$python" -IBu "$dir/valgrind.py" "$out" --cpu "$cpu" --startup-only \
  --compiler "$workspace/new/target/debug/imre" \
  --runtime "$workspace/new/target/release/libimre_runtime.a" \
  --previous-compiler "$workspace/old/target/debug/imre" \
  --previous-runtime "$workspace/old/target/release/libimre_runtime.a" \
  --clang "$clang"
"$python" -IB "$dir/analyze.py" "$out/results" > "$workspace/tables.md"
```

The separate `--startup-only` command compiles a single `pass` under
each revision, checks it against CPython and runs the same Memcheck
checks. It isolates startup and exit findings without user records or
the report pipeline. Run the three commands individually so a nonzero
diagnostic result remains visible.

For a local extraction use `--valgrind /path/to/usr/bin/valgrind`,
`--library /path/to/usr/libexec/valgrind` and `--debug /path/to/symbol-root`.
The loader and library debug links must resolve to their matching .debug
files in the debug tree. Only the diagnostic run uses these extra paths.

To regenerate the checked-in tables and figure directly from the evidence
without running the workload, execute these commands from the repository root.

```bash
dir=benchmarks/diagnostic_report
python3.14 -IB "$dir/analyze.py" "$dir/evidence"
python3.14 -IB "$dir/plot.py" "$dir/evidence"
```

Append `--primary-only` to the analysis command to omit the five-report
series and Valgrind tables.

### Diagnostic tool provenance

The measured host used Debian amd64 packages extracted in the workspace.
Release signatures were checked with sqv and the package hashes against
the corresponding SHA-256 by-hash package indexes. The glibc debug
symbols matched the installed loader, libc and libm build IDs. The
recorded extraction provided their .gnu_debuglink names under the
debug tree as well.

| Package | Debian archive | Version | SHA-256 of .deb |
|---|---|---|---|
| valgrind | trixie | 1:3.24.0-3 | `0359e30820ccee7ee5c8d4c951ca276e3978b18f157d71bd77981de05b344907` |
| libc6-dbg | trixie-security | 2.41-12+deb13u6 | `72164382f8dd9b662abf2152474330e84c84914f0e301123b81716ea4deba71a` |

Use the symbols that match the host's own libc build. The recorded
[diagnostic metadata](evidence/valgrind.json) includes the executable
hashes, annotator options, Memcheck options and nonzero findings.

## Reading the evidence

[audit.py](audit.py) checks every rendered row with independent label,
padding, score and literal marker calculations, plus team counts and the
sum of retained samples. The checker also rejoins title lines and verifies their content. The
full reference hash covers exact line breaks and indentation.
Run this check while no measured job is writing the report.

- [sample.c](sample.c) starts a fresh child with posix_spawn and reaps
  it with wait4. Wall time uses CLOCK_MONOTONIC. CPU is user plus system.
  The environment fixes the Python hash seed, UTC timezone, C.UTF-8
  locale and display width. CPython uses `-BSP` with the explicit
  component directory on PYTHONPATH. The parent reuses only PATH and
  LD_LIBRARY_PATH from the surrounding shell.
  Linux peak RSS is KiB. The driver and its hash checks stay outside the
  interval. Process launch, Python imports or native startup, application
  work, page-cache file I/O, teardown and exit are included. No fsync or
  cache eviction is requested. The application truncates its output on
  open and the driver clears the previous result before each sample.
- A seeded even Williams design balances position and adjacent pairs
  within rounds. Round −1 is warmup. Medians and nearest-rank p95 use all
  measured rows. Paired effects subtract durations within a round before
  taking the median. The descriptive interval resamples whole rounds with
  replacement 4,000 times at a fixed seed, using ranks 100 and 3,901.
  Single-host repeats cannot establish a fleet-wide effect.
- A follow-up series amortizes startup over five reports per process.
  Two balanced blocks of 12 rounds use current O3 for both graphs,
  prior O3 for the control and CPython for the tracked graph, all at
  each density. One excluded warmup per configuration precedes the
  24 measured rounds.
  Each child emits five checked summaries and overwrites the same file.
  The last report is hashed after exit. Separate paused runs hash every
  intermediate file. All timings in the repeated tables are per report.
  RSS remains the process peak.
- Build trials alternate forward and reverse order and include lowering,
  Clang and linking with caches disabled. Rust dev compilers use release
  runtimes at both Python O0 and O3. Bootstrap time is separate. GNU size
  reports text, data and bss. File size counts the entire linked binary.
  The driver verifies artifact digests, affinity, and dynamic dependencies.
- For the separate lifetime run, [lifecycle.py](lifecycle.py) disables
  CPython automatic GC and counts the two exact classes before and after
  a full collection. [observe.c](observe.c) attaches an identity weak key
  to every marked native record using the record ABI of these revisions.
  It checks the full observed population, periodic losses, keys still
  present before the final forced call and keys left after. Timed CPython
  runs use normal GC. Timed native runs omit this observer.
- [counters.c](counters.c) wraps executable references to malloc, calloc,
  realloc, posix_memalign and free. Counts are requests, including resizes.
  Requested bytes include replacement capacity. These exclude unobserved
  shared-library internals and pooled suballocations. In the tracked
  binary a second wrapper counts entries and forced calls. It times only
  calls that made a visible allocation, using thread CPU time. This is
  a proxy for nonempty trials. It includes work done while releasing
  records and the cost of instrumentation. It excludes registration,
  unregistration outside the call, ordinary fast checks and any trial
  without a visible allocation. Control binaries omit the collector
  wrapper. Diagnostic ratios use CPU from the same instrumented process.
- Memory runs pause between complete passes in a single process using a
  pipe handshake, verify the report again and read VmRSS, RssAnon and
  VmHWM. A retained allocator arena can keep RSS high after objects die.
  These readings do not measure heap liveness directly.
- gprofng samples the exact prior and current O3 timing binaries. Experiments use
  `collect app -p hi -F off -a off` and `display text -functions`.
  The text evidence keeps the first 84 lines plus any further cycle
  collector frames. Exclusive times can be ranked. Inclusive times
  overlap. The recorded interval comes from the experiment header.
  Child CPU includes the profiling tool. Samples in libc or inlined
  code may lack detailed attribution.
  Build and measurement commands live in [run.py](run.py).
- Callgrind counts guest instructions for one report per O3 configuration.
  The text evidence keeps the top 32 lines of each exclusive and inclusive
  ranking, cycle collector frames and four selected symbols. Ir counts
  include startup and shutdown. Instrumentation changes allocation and
  execution, and instruction percentages cannot be read as time shares.
- Memcheck includes shared-library calls and counts reallocations differently
  from the linker wrappers. Compare counts within each instrument. The
  evidence keeps the error summaries, all loss categories and stack traces.
  Recorded diagnostic text normalizes process IDs and local paths. The
  complete dumps stay in `$out/valgrind-raw`. Instrumented runs contribute
  no observations to the runtime tables.
