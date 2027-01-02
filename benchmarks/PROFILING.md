# Native profiling

Use the compiler itself to study compile time, or a prebuilt executable to
study program behavior. The Linux sampling driver needs GNU gprofng and
Python 3.10 or newer. It runs the supplied command **once** in the current
directory. Use a fresh directory for each result. Pin the program to the same
CPU as the separate time trials when comparing builds.

```sh
python3 benchmarks/native_profile.py --output benchmarks/local/compiler \
  --label "reachable check" --period-ms 5 -- \
  "$IMRE" check "$ENTRY" --module-root "$ROOT" --reachable-only
python3 benchmarks/native_profile.py --output benchmarks/local/program \
  --label "program" -- "$BINARY" "$INPUT"
python3 benchmarks/native_profile.py --output benchmarks/local/allocated \
  --metric bytes -- "$BINARY" "$INPUT"
python3 benchmarks/native_profile.py --output benchmarks/local/calls \
  --metric allocations -- "$BINARY" "$INPUT"
python3 benchmarks/native_profile.py --output benchmarks/local/replay \
  --tree benchmarks/local/program/tree.txt
```

For a failing compiler check use `--expect-exit 1` and verify the diagnostic
in `stderr`. This measures work only to the diagnostic. Use the original
workload harness to verify full output and record uninstrumented wall time,
user and system CPU, peak RSS, binary size and input identity. When measuring
a cold build, bypass Imre's artifact cache and use an isolated output location.
For warm builds describe the exact prior inputs and cache state. The profiler
forces the C locale and follows only the selected process. Profile clang and
the linker separately for a full build. GNU gprofng can print its own
experiment announcement to standard output.

The CPU report warns when it has fewer than about 200 samples or when its
weight differs by more than 50% from CPU charged to the collector and its
children. Both thresholds are screening heuristics. A small fraction can
reflect missed timer signals or child processes outside the sampled target.
The viewer keeps the original weights and never scales them up to wall time.
For very short runs use a representative larger input or repeat in process,
then compare repeated independent measurements outside the profiler.

Open `index.html` locally. Select a frame to zoom, use Escape to move up,
and search to show the fraction of the selected tree covered by matching
frames. The viewer counts recursive or nested matches once per stack.
`profile.json` records parent indices, inclusive and self weights, the
text tree digest and, when collected here, the executable digest, size,
sampling period and tool version. `profile.folded` exports **self** weights
for stack tools. `functions.txt`, `overview.txt`, `tree.txt`, `display.log`,
`stdout` and `stderr` remain available after the temporary experiment is
removed. Review paths, arguments and symbols before sharing reports.
The parser rejects inconsistent totals, fractional units and empty samples.

- CPU weights are samples multiplied by the profiler's nominal period.
  Lost ticks, poor unwinding and stripped symbols can distort a profile.
  Compare the total with the process CPU reported by a separate run.
  Increase useful work per run and repeat if the sample is sparse.
- Heap weights cover allocation calls intercepted by gprofng. With a private
  allocator, they may reflect only page acquisition. Use the system allocator
  for allocations at call sites. Requested bytes, live bytes, retained
  objects, high-water RSS and allocation counts answer different questions.
- Keep profiling separate from scoring. A suspected hot path needs a
  controlled source or compiler variant, a correctness comparison and
  repeated uninstrumented trials. Use disassembly, dynamic instruction counts
  or the deterministic tools below for a second view of a proposed change.

Run `python3 benchmarks/test_native_profile.py` to check the converter.

## Resource counters for paired application runs

Add `--resource-samples` to `benchmarks/codon_applications.py` to record
one extra row per engine and repetition. The optional `resource_samples`
lists align with `samples_wall_execution_ns`. The warmup is excluded.
Both probes run outside the timed region. Output validation, the order of
the runs and both medians are unchanged.

- `user_ns` and `system_ns` measure child CPU time. With OpenMP these
  can sum to more than wall time.
- `minor_faults`, `major_faults`, `voluntary_switches`,
  `involuntary_switches`, `blocks_read` and `blocks_written` come from
  differences in `getrusage(RUSAGE_CHILDREN)`. The I/O counts use the OS
  accounting units. They are not byte counts. The harness waits for each
  child before starting the next. Running children concurrently in this
  process would invalidate that attribution.
- `steal_ns` is available for a single pinned Linux CPU when the guest
  exposes a counter in `/proc/stat`. It spans the whole sampling interval,
  including setup and validation work surrounding the child. This coarse,
  CPU-wide counter can overlap the guest's process accounting. Never
  subtract it from a measured duration. Omit any unavailable or reset
  counter. A missing value gives no evidence of zero interference.

Run quiet pairs again if the verdict changes with scheduling. Keep the
original rows, including all slow observations. Use the memory harness for
per-process peak RSS. The cumulative child high-water mark cannot measure
individual invocations.

## Dependency planner profiling

`dependency_profile.py` profiles prebuilt native executables with Callgrind and
DHAT. It reuses the complete captured inputs and expected outputs in a dependency
benchmark or comparison JSON. It does not build executables or run performance
benchmarks.

```sh
python3 benchmarks/dependency_profile.py \
  --record benchmarks/local/dependency-comparison.json \
  --binary baseline=benchmarks/local/dependency-planner-buffered/dependency_planner \
  --binary optimized=benchmarks/local/dependency-planner-optimized/dependency_planner \
  --binary rust_bigint=benchmarks/local/rust-reference/planner-bigint \
  --binary rust_i64=benchmarks/local/rust-reference/planner-i64 \
  --sizes 16384 --shapes layered wide \
  --output benchmarks/local/dependency-cpu-profile/comparison
```

Select the actual artifact paths from the timing record. Repeat `--binary
NAME=PATH` for any subset of implementations. `--build-record NAME=JSON` attaches
optional build provenance and checks that it contains that executable's hash.
The input record's own artifact hashes are also checked for membership and
recorded; a newly optimized executable can intentionally differ from those
earlier artifacts. Every executable is hashed before and after profiling.

The driver requires Linux, Python 3.10 or newer, and Valgrind with Callgrind and
DHAT. It discovers `valgrind` on `PATH`, then checks the local Imre tool cache.
For an extracted package, pass both locations explicitly:

```sh
python3 benchmarks/dependency_profile.py \
  --record benchmarks/local/dependency-comparison.json \
  --binary optimized=benchmarks/local/dependency-planner-optimized/dependency_planner \
  --valgrind /path/to/extracted/usr/bin/valgrind \
  --valgrind-lib /path/to/extracted/usr/libexec/valgrind \
  --sizes 16384 --output benchmarks/local/dependency-cpu-profile/optimized
```

`--tools callgrind` or `--tools dhat` selects one profiler. `--cpu` defaults to
the first allowed CPU, and `--timeout` defaults to 300 seconds per process.
Omitting `--sizes` and `--shapes` selects every captured workload. Run diagnostic
profiling separately from clean wall-clock benchmarks.

The output directory must be new. It retains the input record, exact harness
source, profiler versions and hashes, binary hashes, commands, complete stdin and
stdout, stderr, profiler logs, raw traces, and a file manifest. Every profiled
execution must exit successfully, emit no program stderr, and match the complete
expected stdout byte for byte. Partial evidence is retained if a run fails.

`summary.json` includes all exclusive instruction counts and call edges, plus all
allocation stacks, total requested bytes/blocks, peak live bytes/blocks, and mean
allocation lifetimes. Rebuild a summary without executing anything:

```sh
python3 benchmarks/dependency_profile.py \
  --summarize benchmarks/local/dependency-cpu-profile/comparison
```

Callgrind counts **executed machine instructions**, not hardware CPU cycles or
elapsed-time shares. Exclusive function counts reconcile exactly with its
reported total. Inclusive call costs overlap and cannot be added indiscriminately.
Inlining and shared symbol addresses can combine source-level operations; inspect
callers and disassembly before assigning costs to a particular operation.

DHAT replaces allocator routines. Its byte totals describe requested heap
allocation traffic and live allocations, rather than process RSS. Lifetimes use
executed instructions as their unit. Instrumented elapsed times are preserved
only as diagnostics and never contribute to reported performance speedups.

## Deployment size on ELF systems

Measure programs together if they share a runtime. Supply each shipped
library directory in search order. Only explicit directories count toward
the bundle. The inventory reads ELF headers with GNU readelf and never runs
the program. It follows transitive `DT_NEEDED` entries, counts each inode
once and lists unresolved dependencies under `external`. Those entries
usually come from the host. Verify them against the intended distribution.
It does not simulate loader configuration, discover `dlopen` calls, count
source data, or claim that every loadable byte becomes resident.

```sh
python3 benchmarks/native_deployment.py "$IMRE_APP"
python3 benchmarks/native_deployment.py "$CODON_APP" --lib-dir "$CODON_HOME/lib/codon"
python3 benchmarks/native_deployment.py "$APP_A" "$APP_B" --lib-dir "$LIBS"
```

`bytes` is the full on-disk file length. `load_file_bytes` and
`load_memory_bytes` sum the ELF LOAD segment sizes without page rounding.
The latter includes zero-fill space such as BSS. Neither is RSS. Look at
`.text` for machine code, `.rodata` for constants and `.symtab` and
`.strtab` for the cost of native names. Disabling section GC for a second
build isolates the benefit of dropping unreachable data and code.

### Go board game on Linux x86-64, 1 January 2027

These are sizes of saved binaries. Both originals and both stripped
copies printed checksum `3162`. The Python source from the Codon harness
has SHA-256 `12ace3a9a23259542b2f2bd77b55e5f5953f4bf2d19a15fdf877ae9c3764fbff`.
The native Codon source has SHA-256
`f30105b61daa824a84f9696cbcab2c1adffa9d4d0ac2aa8959147f025a88161d`.
Use the pinned [Codon CI build](codon_native/build.py) at `e0cf82cc` and
Imre at `2ab23419` with the jemalloc runtime. The Imre executable here
was built with `--no-cache --opt-level 3 --emit-llvm go.ll` using Clang
18. The Codon executable used `codon build -release`. Generate the sources
using `benchmarks/codon_applications.py --only go` with the matching
checkout and compilers. Rebuilding can change section sizes and paths.

| Program | Executable bytes | Bundled libraries | Sum |
| --- | ---: | ---: | ---: |
| Imre | 5,348,112 | 0 | 5,348,112 |
| Codon | 62,856 | 57,454,547 | 57,517,403 |
| Imre stripped copy | 4,281,408 | 0 | 4,281,408 |
| Codon stripped copies | 59,656 | 55,217,736 | 55,277,392 |

Use GNU `strip -s -o DEST SOURCE` on executables and
`strip --strip-unneeded -o DEST SOURCE` on library copies. Re-run the
inventory on the copies and check the program with the copy directory
first in the library search path. This isolates stripping from compiler
changes. The new Linux `-C strip=symbols` option requests stripping during
linking. Run the profiler on builds that keep symbol names.

The Codon bundle includes libcodonrt, libgfortran, libomp, libgcc_s and
libquadmath from the official artifact. Most of that cost is shared among
programs on a single installation. Imre used the host libgcc_s. The
comparison excludes external system libraries on both sides. The absolute
on-disk size difference says little about allocation traffic or peak RSS.

## Exact instruction counts on Linux

Use Callgrind when sampling coverage is low or you need to distinguish a
removed branch from one that simply ran less often. Install Valgrind and
GNU binutils. Keep symbols in the binary. The driver records one invocation,
the executable and trace digests, command, CPU affinity and captured output.
Use `--expected FILE` for a byte-for-byte stdout check on deterministic
commands, and `--stdin FILE` when required. Standard input defaults to EOF.
Only replay trusted self-collected traces. These files can include paths,
arguments, symbols and program data.

```sh
mkdir stages
IMRE_STAGES="$PWD/stages" imre build python.py --no-cache --opt-level 3 \
    --runtime "$RUNTIME" --clang "$CLANG" --emit-llvm go.ll -o go
python3 benchmarks/native_instructions.py --output counts \
    --symbols stages/functions.tsv --function fn_24 -- ./go
head -n 1 counts/stdout | grep -Fx 3162
python3 benchmarks/native_instructions.py --output replay \
    --trace counts/callgrind.out --symbols stages/functions.tsv \
    --binary ./go --sha256 "$(python3 -c 'import json; print(json.load(open("counts/manifest.json"))["binary_sha256"])')" \
    --function fn_24 --function fn_21
cmp counts/profile.json replay/profile.json
```

The example uses the board game program in the deployment section.
Check raw symbols in the matching `functions.tsv` before disassembling.
The first output line is the game result. The second is elapsed time
and varies on every invocation. The profiler requires the sum of
exclusive counts to match the trace total. It keeps overlapping
inclusive edge costs separate. With `--function`, every executed
address for the named symbol in this executable must match objdump.
The TSV includes zero-count instructions. The driver also accepts
line-only traces without disassembly. It can profile either a native
executable or the compiler itself.

### Board game instruction profile, 1 January 2027

The Go program came from the application harness above. The five
diagnostic builds used the same Clang 18, runtime archive and CPU target.
The runtime was the release jemalloc archive from revision `2ab23419`
with SHA-256
`fa8d6320d17ef8e6957df46874ed1eddda3f9312430de5b3b0e3f385400fdb48`.
Each returned 3162 under Valgrind 3.24.0 with `--tool=callgrind
--dump-instr=yes --collect-jumps=yes`. Values in function columns are
exclusive instructions.

| Implementation stage | Total | Board.useful | Board.move | ZobristHash.update |
| --- | ---: | ---: | ---: | ---: |
| Before copy propagation | 13,252,095,947 | 2,509,275,954 | 1,555,130,295 | 981,070,290 |
| Bounded copies | 13,030,819,403 | 2,440,365,432 | 1,497,276,550 | 886,346,262 |
| Also omit ownership for proven fields | 12,984,118,592 | 2,440,365,432 | 1,464,718,681 | 886,346,262 |
| Borrow children across non-mutating calls | 12,827,475,939 | 2,346,530,598 | 1,434,907,257 | 886,346,262 |
| Also normalize immediate XOR inputs | 12,737,595,547 | 2,346,530,598 | 1,434,907,257 | 805,154,238 |

The combined changes removed 3.88% of the executed instructions on this
input. These are development checkpoints with intervening front-end work.
To isolate the compiler changes, use `ddf4a1981` as the baseline, then
`d25bd0178` for the copy analysis, `fd5571811` for ownership, `d3f2f6212`
for borrowing and `505da79d4` for XOR. The XOR profile used a trial
LLVM module. Its executable and the compiler-generated one had the same
`.text` SHA-256
`9cd9c772fe114b21af2d2a829bd8e5745498592a3fafa74f3ee8d6fd0141a591`.
Use the same runtime for all five builds. Validate independently with ordinary release runs before
claiming a speedup. Memory allocation, cache and branch behavior can all
affect time differently from instruction count.

Valgrind rejected instructions in the native Codon release build on
this host. The same application compiled with
`codon build -release --disable-native --mcpu=x86-64 --mattr=+sse2`
at `e0cf82cc` returned 3162 and executed 4,495,411,643 instructions
under Callgrind. This diagnostic target differs from the timing build.
Keep it out of the performance scoreboard.

### Callgrind across native stack switches

Keep the default symbol check when every instruction belongs to its reported
routine. For a suspended generator, Callgrind can assign instructions after
a stack switch to the coroutine that resumed it. It can also give a recursive
activation a distinct label such as `fn_1.frame'2`. To audit those cases,
repeat the same command with `--physical-pcs` and one or more `--function`
arguments. Use a new output directory. For example, with the paths from an
existing collection run, in the directory used to run the program,

```bash
python3 benchmarks/native_instructions.py --trace "$TRACE" --output counts-by-pc \
    --binary "$BIN" --sha256 "$RECORDED_SHA256" --physical-pcs \
    --function fn_1.frame --function imre_context_yield
```

This joins by object path and instruction address within the exact binary,
including differently labeled samples. It keeps the original logical
function and edge totals. The `physical_symbols` section in `profile.json`
reports each selected symbol's physical count, its contributing labels
and the count charged to its name outside the disassembly. Overlapping
symbols can describe the same machine instructions. Do not sum them.
A mismatched executable hash or a requested symbol with no matching
executed instructions still fails.

For example, in a local diagnostic run of set partition with argument 12,
the CPython and Imre score was 220958. Callgrind recorded 435,235,656
instructions. Of the counts labeled `fn_1.frame`, 1,091,412 came from
21 instruction addresses in `imre_context_yield`. The physical count of
`fn_1.frame` was 71,432,709 including recursive activations. A logical
profile and a disassembly answer different questions here.

## Inspect native decisions before LLVM

Set `IMRE_IR_DUMP=1` on an uncached native build to print the lowered
functions on stderr. Disabled by default. Keep the output private until
reviewed, since string constants and other source values can appear.
For example, run the following where `python.py` is the Go workload.

```bash
mkdir -p stages
IMRE_STAGES="$PWD/stages" IMRE_IR_DUMP=1 imre build python.py --no-cache \
    --opt-level 3 --runtime "$RUNTIME" --clang "$CLANG" \
    --emit-llvm go.ll -o go 2>go.ir
grep 'Board.useful' stages/functions.tsv
grep -F '^=' go.ir
```

Repeat in another directory with `-C int-overflow=wrap64`. Join `fN`
in the dump to `fn_N` in that build's function table. Local numbers
and record field offsets are local to the build. Look for field reads
such as `word_field[2](%0)`, typed list reads and arithmetic marked
`wrap64`. Check the resulting LLVM for conversions, guards and ownership.
A physical field layout by itself does not establish whether its inputs
still cost a conversion.

The dump is a lossy debugging aid. Some operations appear as numeric
discriminants. Count instructions on the final executable and collect
compilation timings with dumping disabled. The managed target retains its
separate `IMRE_ESCAPE_DUMP` switch.

## Attributing Go list costs

The [three-runtime experiment](codon_native/results/2027-01-01/go/README.md)
keeps the optimizer and source fixed, compares physical instructions and
records all process and CPU samples. Two changes reduced the representative
instruction count from 12.715 to 12.496 billion. The last change had no
convincing wall-clock win across 36 pairs. Retain Codon's lead on this case.

## Comparing integer policies

Use a trusted checkout of [Codon e0cf82cc](https://github.com/exaloop/codon/commit/e0cf82cc62ac48e70a458a2d4c6886410482be51)
and CPython 3.14.5. The harness invokes that checkout's `bench/refresh.py`
to stage each program. Set the five paths to the checkout, compiler, matching
distribution runtime archive, Clang 18 and Codon 0.20.9. Use a fresh output
directory and one available CPU. Install GNU time, binutils and Valgrind
for Linux instruction attribution.

```bash
export OMP_NUM_THREADS=1 RAYON_NUM_THREADS=1 PYTHONHASHSEED=0
taskset -c 0 python3.14 -B benchmarks/integer_modes.py \
  --checkout "$CHECKOUT" --compiler "$IMRE" --runtime "$RUNTIME" \
  --clang "$CLANG" --codon "$CODON" --output "$OUT" --rounds 12
```

Use `--apps` in place of `--checkout` to reuse staged application sources.
Repeat `--case` to select workloads. The optional `--case private_words`
runs an eight-element rolling history over a million iterations. This
isolates private integer list storage. Use `--case sum_words` and
`--case sum_wide` to compare [integer reductions](codon_native/results/2027-01-01/integers/words/reductions/README.md)
over mutable lists of small and heap integers. All three probes are
excluded from the application standings and the default run.
For quick wall comparisons use
`--skip-instructions`. Each complete six-round block visits every order of
the three native engines. The process time, program's inner timer, CPython
output check, peak RSS and instrumented instruction counts are distinct
observations. Go's disassembly joins physical addresses by executable and
maps generated symbols through that build's function table. Inspect the
LLVM and per-method opcode counts alongside the raw traces. Compare the
[pre-extension baseline](codon_native/results/2027-01-01/integers/README.md)
with future modes only after checking source hashes and semantics.


See the [guarded workers](codon_native/results/2027-01-01/integers/guarded/README.md)
and [signed-word operations](codon_native/results/2027-01-01/integers/words/README.md)
for the subsequent measurements and the isolated Fannkuch repeat.

The [record and private list profiles](codon_native/results/2027-01-01/integers/words/fields/README.md) include paired repeats and opcode counts for Go and the separate storage probe.

## Source attribution in the rewritten compiler

Set `IMRE_STAGES` and choose `--line-tables` to preserve optimized line
locations. Add `--profile` for frame-pointer sampling. Frame pointers
can change code generation, so the two are independent. The following
uses the staged Go source. Keep the build directory for trace replay.

```sh
mkdir -p "$OUT/stages"
IMRE_STAGES="$OUT/stages" "$IMRE" build "$SOURCE" --opt-level 3 \
    --line-tables --clang "$CLANG" -C int-overflow=python \
    --emit-c "$OUT/unit.c" -o "$OUT/app"
"$IMRE" build "$SOURCE" --opt-level 3 --clang "$CLANG" \
    -C int-overflow=python -o "$OUT/plain"
for f in app plain
do
    objcopy -O binary --only-section=.text "$OUT/$f" "$OUT/$f.bin"
done
cmp "$OUT/app.bin" "$OUT/plain.bin"
taskset -c 4 python3.14 -B benchmarks/native_instructions.py \
    --output "$OUT/results" --symbols "$OUT/stages/functions.tsv" \
    --source-map "$OUT/stages/sources.tsv" -- "$OUT/app"
```

For trace replay pass `--trace`, `--binary`, the recorded `--sha256`
and the same map. The generated DWARF filename contains the SHA-256 of
the map. A mismatched table, repeated address, incomplete lookup or
unreconciled weight fails the report. Keep the executable at its
recorded path. The input trace must be from this binary. The explicit
`cmp` check matters when interpreting a profile as release behavior.
It tests instruction bytes. Data section placement and timing can vary.

- `locations.tsv` lists exclusive counts, ordered by cost. Columns
  include the semantic SSA value, action, layout, allocation decision
  and exact module, function and Python range. Python line and column
  numbers start at one. Byte offsets use a half-open UTF-8 interval.
  C line intervals are half open and point into the saved unit.
- `profile.json` separates the executable and libraries. Within the
  executable, mapped and unmapped counts sum to its total. A mapped
  address is charged to its innermost known action once.
  `via_inline_caller` is a subset charged through inline frames.
  Generated helper lines, headers and missing DWARF locations without
  a mapped caller stay separate. Never distribute them proportionally.
- `inline.folded` contains one exclusive weight per inline path for
  flame graph viewers. These paths describe optimized debug frames.
  Use the gprofng path above for a dynamic sampled call tree. Use
  `--physical-pcs --function im_fn_N` for individual assembly addresses,
  including recursive Callgrind labels with distinct suffixes.

Run `tests/rewrite/source_map.py --compiler "$IMRE" --clang "$CLANG"`
with Python 3.14 and Valgrind on PATH. This checks a multi-module
Unicode sample against real DWARF, verifies totals and exercises
rejection of a stale map.
