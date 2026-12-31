# Edit to diagnostic and verification policy

Keep the native semantics, language coverage and evidence standards in
[real CLI testing](real-cli.md) and [native-only execution](native-only.md).
The critical path during exploration ends at the first decisive diagnostic.

## During an edit

1. Reduce the failing behavior to one program and at least one counterexample.
   Reproduce with the current compiler. Use the fastest check that observes
   the failure. Use one actual native run at the affected optimization level
   for lowering, runtime, warning, exception, ownership and output differences.
   Stop that experiment at the first mismatch and keep the input and evidence.
2. Repeat one unchanged real entry with the same blocker. Shared diagnostics
   justify deferring identical clients to the checkpoint. Exercise diverging
   clients sooner. `tests/entry_diagnostic.py` verifies the wheel and library
   inputs afresh and runs the same reachable checker as the build. It performs
   no native execution. A clean diagnostic alone gives no parity evidence.
3. Keep build dependencies local and reuse incremental Cargo builds with the
   pinned toolchain. Freeze each tested compiler and runtime pair, retain its
   exact digest and check the source snapshot before attaching evidence. Use
   fresh per-test directories. Never reuse a result on the basis of a label.
   Any result or artifact cache must key **all** effective inputs, including
   source and dependencies, build scripts, Python and native toolchain versions
   and bytes, profiles and flags, import paths, data, arguments, initial files,
   platform, locale, environment and deterministic effects. Recompute if any
   input is uncertain. The diagnostic driver has no result cache.

Example with the installed CPython 3.14.5 interpreter and the pinned wheels

```sh
"$CP" -B tests/entry_diagnostic.py click --compiler "$IMRE" --wheels "$WHEELS" \
  --probe tests/fixtures/real_cli/constructor_selector.py
"$CP" -B tests/entry_diagnostic.py black --compiler "$IMRE" --wheels "$WHEELS"
```

## AddressSanitizer scope

Use `tests/real_cli_replay.py` for isolated acceptance cases. The default
native modes are O0 and O3. The program still gets a fresh CPython run,
full and reachable checking and comparison of bytes, exit status and
file effects. Use `--check-only` for an unsupported construct and
`--mode O0` or `--mode O3` when one level is decisive. Keep each
original full family and its rejection controls available.

| Scope of edit | When to use ASan | Required evidence |
|---|---|---|
| Parser, name resolution, typing, pure frontend semantics | Ordinary exploration uses the affected check or native comparison | At integration, finish all affected CPython and native comparisons, including all-definitions O3, and schedule a separate bounded sanitizer set |
| Ownership, reference counts, lifetimes, cycles, raw pointers, layout, ABI, allocation, FFI or unsafe lowering | Immediately, alongside the smallest reproducer and failure path, then again on impacted families at integration | Identity, mutation, aliases, exception cleanup, weak observers, allocation or collector checks as relevant, and sanitizer controls |
| Suspected corruption or uncertain memory effects | Immediately, as for an ownership change | Preserve the first failure and exact artifacts. Re-run the original case and regressions after repair |

Select by actual effect. A frontend change that introduces a shared
closure owner or decodes a differently tagged value needs the second
row. At each coherent checkpoint, keep a separate sanitizer job even
when no single edit triggered it. Include successful native execution,
a deliberately detected isolated instrumentation fault, checker
refusals and affected independent workloads. Record all selection and
deferrals. A timing run must be isolated from this job. Use both a clean
and a failing control to show that the detector is active and the result
classifier works. An intentionally detected fault belongs to the harness
control log, never the compiler pass count.

Report whether generated code, the Rust runtime, both or neither were
instrumented. `--mode asan` requests address checking on the generated
side and links the supplied runtime. A normal Cargo archive remains
uninstrumented. Verify the runtime build and symbols before claiming
runtime coverage. `detect_leaks=0` leaves leaks unchecked. A ptrace
failure of LeakSanitizer is a test-environment failure.

[Default selection](iteration/asan-default.jsonl) and
[explicit sanitizer selection](iteration/asan-selected.jsonl) replay
the same positive and negative case on an intermediate dev build. Each
records 14 deferred cases. O0 and O3 match CPython in the first run. The
second used 5.155 cumulative ASan stage seconds with an ordinary runtime
archive. These receipts test the harness transition only. The initial
Rust edit experiment below measured 5.107, 5.413, 9.138 and 5.257
seconds in the sanitizer compile and execute stages, median 5.335 s.
Total stage time can exceed wall time when lanes overlap.

## At a coherent checkpoint

* Finish all applicable gates before reporting passes. Include accepted
  and rejected programs, renamed and imported equivalents, altered call
  graphs, independent holdouts, full and reachable checking, O0, O3,
  all-definitions O3 and a separate bounded ASan run. Match CPython exit, bytes
  and effects. Keep reachable-only and fail-closed gaps explicit. Rerun
  all affected unchanged clients, the tokenize gate, relevant library suites
  and the independent diagnostic-report canary for affected runtime paths.
* Bound independent comparisons by CPU, resident memory and disk. Start
  with at most four single-core lanes on this nine-core lab, one compile
  job and separate output directories. Shrink the pool before large links,
  memory pressure or contention. Run benchmark measurements in isolation.
  Elapsed batch time and the sum of overlapping durations are different.
* Preserve raw inputs and logs, identify the tested revision and toolchain,
  and report partial coverage and sanitizer exclusions. Recheck the private
  integration tip before a single-parent fast-forward and verify the resulting
  tree and the recoverability of every new blob. Stop if the tip changes.

## Same-diagnostic timing, 2026-12-29

[Raw pairs](iteration/pairs.jsonl) use the frozen compiler immediately
before the class-selector factory correction, Rust/Cargo 1.100.1 dev with
debug info disabled, Clang 18.1.8, CPython 3.14.5 and Click 8.5.1. The header
identifies the actual executables, scripts, probe, libraries and wheels.
On this shared Linux x86-64 machine, both drivers were pinned to CPU 1.
Two differential lanes ran on other cores. These are workflow timings,
not isolated runtime benchmarks.

```sh
taskset -c 1 "$CP" -B tests/entry_diagnostic.py click --compiler "$IMRE" \
  --runtime "$RUNTIME" --clang "$CLANG" --wheels "$WHEELS" \
  --probe tests/fixtures/real_cli/constructor_selector.py --pairs 4
```

Both paths saw the same reduced rejection and the same first unchanged
client error at `click/decorators.py:371:15`. The comparison driver ran the
reduction in CPython and both checking modes, then the normal nine-case
CPython reference and O3 build attempt for the one client. The focused
driver checked the identical sources in reachable mode. Each included
fresh package setup. No native program ran. The measured interval starts
after compilation of the compiler itself. This comparison is specifically
for reproducing a known failure, and will refuse to time a successful build.

| Wall seconds | Comparison | Focused |
|---|---:|---:|
| Reduction median | 1.706 | 0.734 |
| Reduction and client median | 28.146 | 24.858 |
| Minimum to maximum | 22.358–31.084 | 17.966–26.684 |

One conditioning pair preceded four alternating, balanced pairs. The
combined median was 11.7% lower. The ranges overlap and most of the
latency remained in checking the installed package. There is no extrapolation
to other edits, the time to build the compiler, or native application speed.

## Failure-first replay and per-stage evidence

`tests/real_cli_replay.py` accepts one or more `--first NAME` options,
a `--jobs` ceiling (four by default), `--fail-fast`, `--mode` and a fresh
`--receipts DIRECTORY`. Each case has its own source tree, installation,
working directory, home and temporary space. The runner caps concurrency
by available CPU affinity, memory and scratch space. Count all active
suites against the same budget. Use one lane for shared state and timing.
A failure in a priority batch stops further admission with `--fail-fast`.
All other selected cases run by default. The completion receipt names
both unselected and unfinished cases.

Select the exact previous failure first. Include an affected positive and
negative control according to which code consumes the changed operation.

| Changed area | First check | Checkpoint extension |
|---|---|---|
| Parameter and field inference | `document-aliases --first document` | Mapping controls, mutable aliasing and both checking modes |
| Parent call binding | `base-selectors --first explicit` | Parent keywords, factories, all direct and installed clients |
| Comparison dispatch | `guarded-returns --first bad_decl` | Inequality, order, inherited hash pairs and sort schedules |
| Exception storage | Reproduce the exact caught class and imported counterpart | Erased owners, standard library exceptions, aliases and two modules exporting the same class |
| Shared IR, ABI or object lifetime | Reproduce the failing owner and alias | All impacted families, sanitizer, library suites and independent workload |

Keep the normal full suites. A focused mode or chosen subset does not grant
a broader pass. For example, compare the failed alias first at O0, then run
the whole family in all applicable modes.

```sh
"$CP" -B tests/real_cli_replay.py document-aliases --compiler "$IMRE" \
  --runtime "$RUNTIME" --clang "$CLANG" --first document --case document \
  --case record_unused --mode O0 --fail-fast --receipts "$OUT/probe"
"$CP" -B tests/real_cli_replay.py document-aliases --compiler "$IMRE" \
  --runtime "$RUNTIME" --clang "$CLANG" --first document --mode O0 --mode O3 \
  --mode allO3 --receipts "$OUT/all"
"$CP" -B tests/real_cli_replay.py document-aliases --compiler "$IMRE" \
  --runtime "$ASAN_RUNTIME" --clang "$CLANG" --mode asan --jobs 1 \
  --case document --case record_unused --receipts "$OUT/asan"
```

Each JSON file is named by the SHA-256 of its exact bytes. Separate oracle,
check, compile, execution and result records carry per-case elapsed time,
input and output digests and the executable digest when applicable. A build
must produce the exact file subsequently executed. The installed flag,
program and modules, argv, environment, tool digests and stage are part of
the input identity. Temporary paths intentionally make the key stricter.
Timing excludes artifact hashing. These are receipts only. In particular
they do not establish an immutable system image or complete dynamic library
closure, so do not use them to skip CPython or any native validation.

[Smoke evidence](iteration/phase-smoke.jsonl) retains the content addresses
and full records. A two-case O0 selection recorded 14 deferrals, and both
checks were then run on all 16 mapping cases on two cores. The separate
pre-fix exception control deliberately printed the wrong module. It failed
after one O0 execution and reported exactly 42 deferred cases. The corrected
runtime requires fresh, complete comparisons.

## Editing Rust through the first verdict

Use [the timing driver](../tests/iteration_rust.py) with the frozen,
paired tools from the [Rust 1.101.0 checkpoint](iteration/rust-1.101.md).
Use an idle machine, one CPU and an exclusive Cargo target directory.
Warm dependency builds are allowed. Never point the driver at a frozen
artifact directory. It makes its own source copy and temporarily puts a
deliberately incorrect runtime into the working target.

```sh
export RUSTUP_TOOLCHAIN=1.101.0
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=1
taskset -c 6 "$CP" -IBu tests/iteration_rust.py \
  --target "$target" --compiler "$frozen/imre" --clang clang-18 \
  --out "$out/edit-times.jsonl" --pairs 4
```

The edit repairs the qualified CSV exception class name. Each arm
rebuilds the faulty runtime and observes the exact wrong bytes in an O0
binary. Timing begins before writing the corrected Rust source. It
includes the locked incremental Cargo rebuild, fresh CPython invocation,
both checkers, uncached linking and execution, output comparison and
cleanup. Full runs check O0, O3, all-definitions O3 and ASan O0. Focused
runs stop at the O0 comparison. The successful focused case leaves three
modes pending for the next full gate. This experiment measures latency
on one real defect. Runtime performance of the resulting binary is a
separate question.

### First run and reproducibility finding

All ten arms, including one warmup per arm, observed the expected
mismatch then matched CPython. The final byte-reproducibility assertion
**failed**. Rebuilding the same source in an incremental Cargo target
produced varying archive digests. Keep the [original samples](iteration/edit-times-initial.jsonl)
and [exact driver and failed assertion](iteration/edit-times-initial-driver.json).
There is no cache hit or reusable correctness result here.

| First arm | Full, seconds | Focused, seconds | Difference in seconds |
|---|---:|---:|---:|
| Full | 47.932 | 23.763 | 24.168 |
| Focused | 79.171 | 33.966 | 45.205 |
| Full | 73.166 | 32.520 | 40.646 |
| Focused | 60.605 | 53.737 | 6.868 |

The four measured pairs gave medians of 66.886 s and 33.243 s.
The median paired difference was 32.407 s. The corresponding medians
for Cargo alone differed by over 7 seconds, despite the identical edit.
The extra three modes consumed 13.264, 18.156, 29.882 and 16.638 seconds
of recorded subprocess time within the full runs. A 50.3% reduction
in the two sample medians therefore cannot be attributed entirely to
test selection. No result here establishes a general percentage gain.

The revised driver records both archive digests for every arm. It
requires disjoint sets for faulty and corrected builds and matching
source input hashes. It independently checks the mismatch, corrected
observations and full suite completion per arm. The first correct O0
observation and subsequent full verdict now share the same timer and
archive, even if Cargo rebuild costs vary. Use `--require-reproducible`
to make archive variation a separate hard failure after writing the
summary. Always record the reproducibility flag and retain the hashes.

### Isolated replication with a within-build cutoff

[Raw samples, archive and source digests](iteration/edit-times-replicate.jsonl)
use the revised driver with CPU 6 and Rust 1.101.0. Both warmups and all
eight measured runs reproduced the faulty output and checked the repaired
bytes against a fresh CPython process. The focused arm deliberately left
O3, all-definitions O3 and address checking pending. The full arm performed
all of them on its own newly rebuilt archive.

| First arm | Full (s) | Focused (s) | Paired difference (s) | First O0 verdict in full (s) | Remaining in full (s) | ASan work in full (s) |
|---|---:|---:|---:|---:|---:|---:|
| full | 70.381 | 32.157 | 38.224 | 45.850 | 24.531 | 5.619 |
| focused | 50.812 | 29.403 | 21.409 | 34.221 | 16.591 | 5.387 |
| full | 57.607 | 37.370 | 20.237 | 38.096 | 19.512 | 7.331 |
| focused | 51.504 | 43.486 | 8.018 | 35.841 | 15.663 | 5.139 |

The four full and focused medians were 54.556 s and 34.763 s.
The median paired difference was 20.823 s. Cargo alone took
medians of 27.150 s and 25.425 s. For the same build inside each
full run, median time to the first decisive O0 observation was 36.968 s.
The median additional wait for remaining validation and cleanup was 18.051 s.
ASan compile and execution accounted for a median 5.503 s of that stage.
These timings cover generated code with an ordinary runtime archive and
leak detection disabled. They do not estimate instrumented Rust costs.

The run produced 10 distinct faulty and 10 distinct repaired archive
hashes. The sets were disjoint. Byte reproducibility was absent again.
Each arm executed the archive it built. The timing data apply to this
one CSV edit and host. They cannot establish a general throughput gain.
