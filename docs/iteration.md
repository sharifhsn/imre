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

### What the checks caught

[The historical comparison log](iteration/check-outcomes.csv) covers 65
serial development batches through the last December 31 checkpoint. There
are 845 complete fixture and revision combinations, representing 209
different fixture names. Some releases repeated the same inputs and errors.
This is a selected sample of development work. It cannot estimate the
probability that an arbitrary compiler change will break a program.

| Failure pattern | Comparisons |
| --- | ---: |
| None | 839 |
| All three native executions or builds | 5 |
| Only the sanitizer run | 1 |
| Only plain or only optimized | 0 |

The five shared failures cover exception text (`optional_store`), AST
display, an abort in `python_ast_bindings` and two rejected builds of
`reflected_arithmetic`. The sanitizer-only failure was a 32-byte leak in
`module_thread`. Two separately selected graph probes (`graph-untyped`
and `lists-untyped`) both produced the right output and leaked under ASan.
Those probes are outside this table. A separate scan found 25 earlier
check diagnostics on 17 fixture names that never reached all three runs.
A successful result in every mode can still share a compiler mistake.
CPython supplies the independent output oracle.

The CSV retains the batch identifier and fixture stem. A mode starts at
the timestamp immediately preceding `<stem>-<mode>` and passes only with a
matching `OK <stem>-<mode>` line. The next timestamp bounds its duration,
rounded to whole seconds. Intervals include uncached builds, execution,
comparison and the work until the next timestamp. In particular, the final
mode can include the next CPython reference and checker. The totals are
4,194 s optimized at O3, 4,456 s sanitized at O3, and 4,007 s plain at O0.
Each median is 4 s. These observations explain why doing every comparison
on every edit is expensive. They do not isolate compiler optimization
from LLVM level or allocator choice.

For a local edit select one or more entries from `SPECIALIZATIONS`.
The option is repeatable and rejects unknown fixtures. Leave it out to run
the ordinary suite. Run the full suite at a checkpoint. Add the sanitizer
immediately when changing ownership, aliasing, reference lifetimes or
exceptional cleanup. Include plain execution early for a specialization
or optimizer change to distinguish it from a shared lowering problem.

```sh
"$CP" -IB tests/differential.py --compiler "$IMRE" --runtime "$RT" \
  --clang "$CLANG" --fixture unions/eager_types.py --opt-levels 3
"$CP" -IB tests/differential.py --compiler "$IMRE" --runtime "$SYSTEM_RT" \
  --clang "$CLANG" --fixture classes/scoped_receiver.py --opt-levels 3 --sanitize
```

## Fast frontend coverage

Check the accepted programs and expected diagnostics before linking. Use
the same compiler as the native comparison. No runtime archive is required.

```sh
"$CP" -IB tests/differential.py --compiler "$IMRE" --check-only
"$CP" -IB tests/differential.py --compiler "$IMRE" --check-only \
  --fixture iterator_pipelines/callback_producers.py \
  --fixture callables/wrapper_metadata.py
```

The checker uses up to four processes and respects CPU affinity on Linux.
Each input has a private directory. Expected rejections must produce a
diagnostic and exit 1. Positive inputs use the reachable definitions that
an ordinary native build would compile. A default all-definitions check
can reject unreachable code, which gives a misleading failure here.

During the flat AST migration this sweep covered 227 accepted inputs and
34 expected rejections, including the decorated generator that the Rust
unit suite missed. On an x86-64 Linux edit build one serial pass took
74.0 seconds and a three-CPU pass took 21.6 seconds. These are individual
workflow measurements with concurrent Rust work. Use them to budget a
check, not to predict a speedup. Both skip LLVM, linking and execution.
Keep the native checks above for values, error text, ownership and
optimizer changes.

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

## An optimized dependency profile for local edits

Use the named `edit` profile when repeatedly building or testing the
compiler. Cargo optimizes third-party dependency code at level 1 and
reuses it between builds. The workspace remains incremental, with
debug assertions and overflow checks enabled in the compiler. This
profile disables dependency debug assertions. Run normal CI before
relying on dependency invariants or comparing release performance.

```sh
export CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="$PWD/target"
cargo build --locked --profile edit -p imre-compiler --bin imre --timings
cargo test --locked --profile edit -p imre-compiler --lib --timings -- --test-threads=2
cargo test --locked --profile edit -p imre-compiler --bin imre
```

Keep the same checkout path, lockfile, compiler and target directory for
edits. The named profile already separates artifacts from the default and
release profiles. A second Cargo build in the same profile waits for the
first build's directory lock. Run the current reduced case against the
last completed executable while a new one builds, and record the exact
binary used. Avoid full cache purges. Check free bytes and inodes on
both the workspace and any temporary filesystem. Retire superseded
executables after verification, preserve reproducible evidence, and
keep one warm dependency cache for each active toolchain.

### Measurements on 1 January 2027

Rust 1.101.0, x86-64 Linux, two build jobs and two test threads. The edit
target was on a memory-backed filesystem. The standard target was on the
workspace filesystem. Both had warm dependency caches. Parallel activity
and the different filesystems affect these observations. They measure
the end-to-end development setup, without isolating a single Cargo flag.

The first edit-profile compiler library test build took 214 seconds.
The 849 passing tests took 102.15 seconds and one was ignored. An earlier
default-profile suite at an adjacent revision had 848 passing tests and
one ignored, with 694.16 seconds in tests. On the next source revision,
the edit-profile rebuild took 79 seconds and the 849 passing tests took
122.29 seconds. The end-to-end time was 202.77 seconds. CLI tests in the
edit profile ran in 0.14 seconds after compilation.

The available Ohm installer advertised Rust 1.100.0 while this workspace
requires 1.101. The measurements use the supported compiler. Reevaluate
Ohm when it covers the workspace toolchain and compare identical source
changes and cache states.

## Warm edit measurements

On January 1, twelve consecutive selected compiler changes from the
`59953955e` to `44d9fd992` development sequence took 24.24, 56.23, 59.06,
30.14, 69, 30.63, 43.64, 22.08, 63, 47.57, 28.28 and 26.67 seconds to
produce a usable CLI with `cargo build --locked --offline --timings
--profile edit -p imre-compiler --bin imre`. The median was 37.14 seconds.
An edit spanning IR, contracts, LLVM and regex took 298 seconds and peaked
at 2,144,420 KiB. Resource contention and edit scope varied. These are
observations of the feedback loop, not matched before/after speedups.

Keep Cargo's build directory fixed. Hard-link completed, immutable CLI or
archive snapshots before starting longer checks. Stage a changed source file
with a fresh modification time. Restoring the original timestamp when copying
older source over a newer checkout can defeat a timestamp-based freshness
check. Verify the rebuilt package and archive digest before using a snapshot.
Keep generated compiler and target runtime artifacts isolated when editing
the ABI.

## Editing Imre and the flat Ruff checkout together

Use Python 3.11 or newer and the workspace Rust toolchain. Start with
the revision in `Cargo.toml` checked out in a sibling Ruff working tree.
The helper reads the exact source from `Cargo.lock` and provides a
Cargo patch and a temporary lockfile using `resolver.lockfile-path`.
It leaves the tracked manifest and lock untouched. The patch covers all
26 currently linked packages, including ty. Cargo runs with `--locked`
so dependency changes requiring resolution fail explicitly. Make and
review those changes in the normal pin update.

```sh
python3 tools/test_ruff_dev.py
python3 tools/ruff_dev.py ../ruff tree -p imre-compiler --prefix none
python3 tools/ruff_dev.py ../ruff build -p imre-compiler --profile edit \
  --config 'profile.edit.package.ty_python_core.opt-level=0'
python3 tools/ruff_dev.py ../ruff test -p imre-frontend --test whole_program \
  --profile edit --config 'profile.edit.package.ty_python_core.opt-level=0'
```

Use the same target directory, toolchain, paths and profile throughout
the edit. Inspect `tree` when changing the setup. All Ruff and ty
packages must originate from the checkout. Cargo's older `paths`
override gave warnings about changes to dependency edges. Using
`--config` before the subcommand also lost the overlay when a second
configuration was passed after the command. Keep both configurations
after the subcommand. At publication run Cargo directly with the new
public git pin, normal profile and `--locked`. Preserve the resulting
compiler separately if experiments will overwrite the target binary.

On this Linux host a full git revision change to `6886333cd` took
289 s for an edit-profile Imre build with two Cargo jobs. The first
local path build reused registry dependencies and took 242.65 s.
Changing the binding API in ty core under the normal dependency
optimization level took 162.51 s. Other concurrent tests and compilation
affected these times. An initial opt-level zero integration attempt
hit a partially edited frontend, so its time is excluded from the
successful warm measurements below.

The following is one short edit sequence with two Cargo jobs on CPUs
0 and 1. Only ty core had the optimization override. Run the build
command above through GNU time with `-f '%e %M'` and use the same
checkout each time. The predicate change exchanged the two side-effect
free terms of the first disjunction in `runtime_binding` at Ruff
`6b8fe8362`. The restoration was checked against Git.

| Warm change | Seconds | Peak KiB |
| --- | ---: | ---: |
| Imre class-local lookup shortcut | 4.55 | 267,004 |
| ty lookup predicate | 10.16 | 584,596 |
| Restore that predicate | 9.11 | 587,920 |
| No change | 0.74 | 59,568 |

The two ty edits rebuilt ty core, Imre frontend and the binary. The
parser and other dependencies stayed fresh. These small edits and the
earlier API change are different experiments. This profile is for
reduced tests. Its slower type indexing makes it unsuitable for
reporting compiler speeds.

Publishing the complete revision `6b8fe8362` and repinning without
overrides took 139.65 s at 757,224 KiB with the same two Cargo jobs
and less contention. Plan on paying the revision change at integration
boundaries even when normal edit builds stay fast.

### Editing semantic IR

The edit profile now builds the small `imre-ir` package at optimization
level 1. Its debug assertions and incremental builds stay enabled. The
frontend, analysis and backend retain their existing settings. This
targets the cost of constructing and verifying each program. On the
[Black probe](../benchmarks/rewrite/README.md#ssa-copies-on-black-and-the-application-suite),
verification fell from 521 to 95 ms with both the profile and source join
changes. The matched-profile figures were 126 and 102 ms.

With two Cargo jobs on CPUs 2 and 3, the first IR profile change and
relink took 20.46 s at 264,180 KiB. Subsequent IR changes took 8.86 and
12.07 s in this environment. This is a warm edit workflow. The time
saved depends on how many programs run per compiler edit.

## Checking descriptor changes across both repositories

The shared descriptor edit at Ruff `d3f33ea23` exercised both a new
small algorithm module and edits to ty's inference code. The following
are individual elapsed times on the shared runner, with concurrent
background work. The measurements describe different edit scopes.

| Operation | Seconds |
| --- | ---: |
| Rebuild Imre after changing the local fork and method representation | 79.91 |
| Rebuild after editing Imre's argument binder | 21.38 |
| Two following Imre-only edits | 14.96, 13.02 |
| Rebuild the optimized ty test binary with a single build CPU | 1,037 |
| Full ty Markdown run with two test threads | 587.15 |
| Update the Git revision in the pinned Imre build, two CPUs | 468 |

The ty build includes a 70-second pause for benchmark isolation.
Use the [private lockfile workflow](#editing-imre-and-the-flat-ruff-checkout-together)
until a complete change is ready to pin. The last row changes the
source identity for all 26 Ruff and ty packages in Cargo, even when
only one dependency's source has changed. Reuse the same target
directory and pin once. The ty algorithm tests and one descriptor
Markdown file were the first checks. The full Markdown run remained
a separate integration check because this change also affects ty users.

### Editing a query in ty

For the nested-write change in `ty_python_core`, the fork's 119 core
tests took 59.66 s including rebuilding on CPUs 2 and 3. The corresponding
local Imre edit build using `tools/ruff_dev.py` with the core package at
opt-level zero took 61.99 s and peaked at 801,864 KiB. This included
several changed Imre crates and some time waiting on another Cargo
command. Rebuilding from the [new public pin](https://github.com/sharifhsn/ruff/commit/5a00796626f55dfc5cfd52919f4afabce90c42a4)
took 752.05 s with 752,824 KiB peak RSS on CPUs 0 and 1. The full
differential suite was active on the other two CPUs during most of the
latter build. These are individual developer observations with different
load and compiler settings, not a controlled speedup estimate.

The two binaries report identical coverage and issue counts on the
[Black probe](../benchmarks/rewrite/README.md#property-access-on-the-black-dependency-graph).
Use the unoptimized local dependency build for small reproducers. Its
full graph construction took 126 s on one shared CPU. On the optimized
dependency build even a fresh process can construct this graph in
seconds. Keep the optimized dependency artifacts for full applications.

## AddressSanitizer in the native differential loop

For temporary test executables on Linux with Clang 18, its matching
shared ASan runtime and LLD, use the optional driver below. It preserves
instrumentation, frame pointers and the normal CPython and wrap64 checks.
The shared library must remain at the configured Clang installation.
Use the regular compiler for standalone distribution or profiling. This
test setup disables leak detection for the conservative collector.

```sh
export IMRE_SAN_CLANG=clang-18
export ASAN_OPTIONS=detect_leaks=0:abort_on_error=1
unset IMRE_CACHE_DIR
python3.14 -B tests/rewrite/native.py --compiler target/edit/imre \
    --clang "$PWD/tests/rewrite/clang-asan" --ubsan --jobs 2 \
    --case attr-reflect-raises --case attr-keys-cyclic
taskset -c 4 python3.14 -B benchmarks/rewrite/sanitized_link.py \
    --compiler target/edit/imre --clang "$IMRE_SAN_CLANG" \
    --rounds 10 --output sanitized-link.json
```

The [measurement](../benchmarks/rewrite/sanitized-link.json) used one
small C++ exception program at O0, CPython 3.14.5, Clang and LLD 18.1.8,
GNU ld 2.44, CPU 4, and alternating execution order. Each isolated link
used exactly the same instrumented object. Full builds started Imre in
a fresh process with its native cache disabled. Each binary was checked
for the ASan symbol, linkage mode, normal exit and byte-exact output
outside its timing window.

| Linker | ASan | Median link | Median build | Executable bytes |
|---|---|---:|---:|---:|
| GNU ld | Static | 301.92 ms | 409.62 ms | 1,555,152 |
| GNU ld | Shared | 126.19 ms | — | 33,312 |
| LLD | Static | 85.05 ms | — | 1,580,808 |
| LLD | Shared | 60.83 ms | 257.16 ms | 26,656 |

LLD with shared ASan won all ten paired link measurements and nine of
ten complete builds. This is a local observation on a short test. The
executable sizes exclude shared libraries, and the relative benefit
depends on how much work precedes the link. Rust rebuild time, optimizer
throughput and unsanitized runtime are separate measurements.
