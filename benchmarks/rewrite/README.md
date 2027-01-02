# Rewrite measurements

Use the [reference](../../docs/rewrite/audit.md) to compare a replacement
compiler with a known program. The data here come from January 1, 2027.
Run the harnesses in this checkout with an explicit compiler path. Rebuild
the old product in a separate worktree at `pre-rewrite-2027-01-01`.
The compiler used the Cargo edit profile, the native jemalloc runtime used
dist, the program used O3 and the host was Linux x86-64 with a four CPU
quota and 16 GiB memory limit. See the executable hashes in
[tools.json](reference/tools.json). The exact old compiler and runtime
were preserved locally before the rewrite. The runtime sources were
unchanged between its build and the reference commit.

## Runtime

CPython 3.14.5 gave 669 for primes 5000 (0.62 s) and 3162 for Go
(32.71 s). Each native program matched. Codon timing and instruction
counts come from different compilations. Times are 12-round process
medians on CPU 4. Callgrind requires a portable Codon build. Go uses
the upstream typed Codon port. The binary size excludes shared libraries.
RSS is a separate GNU time sample. Measurements overlapped work on other
cores. Do not infer a small timing difference from these samples.

| Workload | Policy or compiler | Wall ms | Instructions | Binary bytes | Peak KiB |
| --- | --- | ---: | ---: | ---: | ---: |
| Primes | Python semantics | 10.885 | 77,384,340 | 5,121,144 | 3,220 |
| Primes | wrap64 | 12.795 | 25,707,079 | 5,078,720 | 3,068 |
| Primes | Codon 0.20.9 | 59.579 | 200,789,183 | 112,544 | 7,228 |
| Go | Python semantics | 3,288.039 | 11,681,017,600 | 5,301,224 | 5,544 |
| Go | wrap64 | 4,293.102 | 11,618,021,030 | 5,261,816 | 5,572 |
| Go | Codon 0.20.9 | 2,022.772 | 4,495,459,012 | 62,856 | 8,636 |

Each Imre policy beat Codon in 12 of 12 primes trials and 0 of 12 Go
trials. Go wrapping won 5 of 12 against default, with median paired ratio
1.11. It cut instructions by only 0.54%. Both Go modes recorded 1,310,561
jemalloc malloc calls and 6,694,925 list retains. These are observed calls
at specific entry points. They exclude inlined work. The [Go profiles](reference/go/summary.json)
include disassembly attribution, allocation and ownership counts, alongside
[raw times](reference/go/samples.json). The [primes profiles](reference/primes/summary.json)
and [samples](reference/primes/samples.json) illustrate why a reduction in
instructions is insufficient evidence of faster end-to-end execution.

## Compiling a Python program

[Bundled toolchain](reference/cache.json), Clang and LLD 18.1.8, CPU 2,
one sample per cell, milliseconds. Each cold build uses a fresh application
cache. Each repeat removes the output executable. Each edit also appends
`print(207)` and checks a fresh CPython result. All repeats report an
actual artifact hit and all edits a miss. The AST edit reused its traversal
object. Normalization removes only the finite elapsed time field on the
two timed upstream programs. Process peak RSS from GNU time measures the
maximum, not the sum of simultaneous children.

| Program | Policy | Check | Cold | Repeat | Edit | Cold peak KiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Go | Python | 749.1 | 2,694.5 | 28.1 | 3,442.7 | 177,780 |
| Go | wrap64 | — | 3,533.8 | 32.0 | 4,173.4 | 178,236 |
| Primes | Python | 93.0 | 745.4 | 53.8 | 521.8 | 176,756 |
| Primes | wrap64 | — | 853.3 | 21.0 | 647.9 | 177,368 |
| AST expression fixture | Python | 377.5 | 1,719.7 | 30.6 | 1,091.8 | 179,352 |

The [explicit Clang series](reference/explicit-clang.json) uses a custom
toolchain option that disables the reference artifact cache. Its Go cold,
repeat and edit times were 11.16, 7.89 and 6.68 seconds in default mode.
Load and linker differ between series. Black 26.12.0 via CPython ran the
`--code` probe. Imre failed at the decorator at `black/__init__.py:281`
after 59.47 seconds checking and 61.01 seconds building. A separate check
under heavier load took 218.23 seconds to fail there. Reporting earlier
failure cannot demonstrate a speedup. The [AST differential suite](../../docs/python_ast.md)
matched on 386 cases and 1,127,237 records in a fresh reference rerun.
The suite exercises the native parser independently of Python compilation.

## Reproduction

Use a trusted Codon checkout at `e0cf82cc62ac48e70a458a2d4c6886410482be51`,
Codon 0.20.9, CPython 3.14.5, GNU time, binutils and Callgrind. Provide
absolute executable and archive paths. Choose available cores on the host.
For the bundled compiler place the native `imre-toolchain` containing Clang
and LLD next to the executable and remove custom compiler and loader
environment variables. For Black set `BLACK` to a directory containing
`site` with the unpacked pure Python wheels specified by
[the real CLI suite](../../tests/entry_diagnostic.py) and `stdlib` with
CPython's `token.py` and `tokenize.py`.

```sh
export OMP_NUM_THREADS=1 RAYON_NUM_THREADS=1
python3.14 -IB benchmarks/rewrite/surface.py > surface.json
taskset -c 4 python3.14 -B benchmarks/integer_modes.py --checkout "$CODON_SRC" \
    --compiler "$OLD" --runtime "$RT" --codon "$CODON" --clang "$CLANG" \
    --output "$PWD/integers" --rounds 12 --time "$TIMER" --case primes --case go
taskset -c 2 python3.14 -IB benchmarks/rewrite/measure.py --compiler "$BUNDLED" \
    --runtime "$RT" --time "$TIMER" --apps "$PWD/integers/sources" --cache-trace \
    --case go --case primes --case ast --output cache.json
taskset -c 2 python3.14 -IB benchmarks/rewrite/measure.py --compiler "$OLD" \
    --runtime "$RT" --time "$TIMER" --apps "$PWD/integers/sources" \
    --clang "$CLANG" --black "$BLACK" --output explicit-clang.json
```

An unsupported program produces a report and nonzero exit. The last
command therefore fails on the reference revision. Keep every result.
Compare only successful, correct runs with the same flags, toolchain,
mode, inputs and cache configuration.

## First native checkpoint

Same staged sources, machine, tool versions, affinity, warmup and 12
balanced orders as above. Raw [tool hashes](first-native/tools.json),
[primes samples](first-native/primes/samples.json),
[Go samples](first-native/go/samples.json) and
[primes](first-native/primes/summary.json) and
[Go](first-native/go/summary.json) profiles include losses and the
standalone GNU time measurements. CPython 3.14.5 took 0.51 and 13.45 s
in this batch. Native outputs matched 669 and 3162. Use the within-batch
comparisons. The large absolute shift in Codon and CPython wall times
makes old wall times unsuitable as speedup denominators. Go and primes
used the first native build just before the independent tuple subscript fix.

| Program | Policy | Wall ms | Timed region ms | Wall wins vs Codon | Instructions | Binary bytes | Peak KiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Primes | Python | 81.10 | 78.40 | 0/12 | 1,077,287,748 | 21,544 | 1,408 |
| Primes | wrap64 | 28.51 | 26.26 | 12/12 | 145,183,032 | 16,720 | 1,280 |
| Primes | Codon | 35.42 | 26.58 | | 200,837,710 | 112,544 | 7,136 |
| Go | Python | 1,899.43 | 1,895.67 | 0/12 | 9,364,876,259 | 48,152 | 2,944 |
| Go | wrap64 | 1,638.55 | 1,634.34 | 2/12 | 7,016,587,130 | 38,776 | 2,944 |
| Go | Codon | 1,264.94 | 1,254.57 | | 4,495,564,052 | 62,856 | 8,516 |

Imre links libgc dynamically here and adds GMP for programs with wide
integers. Codon links its own separate libraries. Compare executable sizes
separately from deployment size. The timed region of wrapping primes
won only 6/12. Startup accounted for most of its wall advantage.
The default primes loop spent 300,636,696 instructions in int_add.
Both modes allocated 4,998 cursors. Both Go modes called GC_malloc_kind
12,227,867 times against 1,178,452 in portable Codon. Count one layer,
since public allocation entry points call into this same layer. No Imre
reference counting functions were emitted. Default Go executed 28,618,015
calls into integer helpers from Board.useful and 13,482,686 from Board.move.
No application-specific invalidation or benchmark exclusions apply.

Reproduce with `NEW=target/edit/imre` and the reference tools above.

```sh
taskset -c 4 python3.14 -B benchmarks/integer_modes.py --checkout "$CODON_SRC" \
    --compiler "$NEW" --codon "$CODON" --clang "$CLANG" \
    --output "$PWD/native" --rounds 12 --time "$TIMER" --case primes --case go
taskset -c 2 python3.14 -IB benchmarks/rewrite/measure.py --compiler "$NEW" \
    --time "$TIMER" --apps "$PWD/native/sources" --cache-trace --clang "$CLANG" \
    --case primes --case go --case ast --output native-compile.json
```

The [first compile report](first-native/compile.json) uses the revision
with tuple subscripts. Both policies produced matching outputs after a
source edit in both programs. Each repeat invoked Clang again. The AST
fixture failed at the import. These single compile samples overlapped a
Rust test build and profiling and are for reproducibility, not a speedup
claim. Running tests with the historical compiler crate's dev dependencies
required an additional Rust build of 253 s. Reusing the regular feature
set for the targeted tests took 4.71 s in the next invocation.

## Frame placement

[Raw paired data](frame-storage) compare the lifetime change against the
first native binaries and the same host-targeted Codon binaries. Each row
uses all six order permutations and verifies the CPython output on every
invocation. The two policies run in separate batches. The paired baseline
wall times differ from the earlier table.

| Input | Policy | Prior ms | Frame ms | Codon ms | Frame instructions | GC_malloc_kind calls |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Primes | Python | 123.16 | 91.67 | 51.59 | 751,342,931 | 0 |
| Primes | wrap64 | 61.71 | 58.63 | 73.21 | 150,168,508 | 0 |
| Go | Python | 2,044.90 | 1,949.47 | 1,397.26 | 7,747,505,059 | 1,082,664 |
| Go | wrap64 | 1,746.08 | 1,788.15 | 1,382.24 | 5,424,464,815 | 1,082,664 |

The 21 iterator sites on Go and two on primes now use frame storage.
Both Go modes removed 11,145,203 collector calls. Wall time did not
consistently track instruction savings. The wrapping primes binary has
no GC or GMP dependency, but executed more instructions after this change.

Use a completed integer_modes output including its binaries as BASE.
The comparison harness checks binary and source hashes, reads its verified
CPython answers and retains the raw order, resource samples and timings.

```sh
taskset -c 4 python3.14 -B benchmarks/rewrite/compare.py --base "$BASE" \
    --compiler "$NEW" --apps "$BASE/sources" --clang "$CLANG" --time "$TIMER" \
    --output "$PWD/frame" --case primes --case go --rounds 6
```

## Zero test on a count

[Paired primes data](count-demand) use the same comparison command with
`--case primes --rounds 12`. Baseline denotes the first native binary.
The candidate includes frame placement. The two batches reused the same
Codon binary. The kernel column excludes process startup. Every invocation
printed 669. Each candidate won all 12 paired wall and kernel measurements
against both peers.

| Policy | Baseline ms | Candidate ms | Codon ms | Candidate kernel ms | Codon kernel ms | Candidate instructions | File bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Python | 80.13 | 8.95 | 36.31 | 6.52 | 26.93 | 94,854,019 | 21,544 |
| wrap64 | 27.97 | 5.25 | 38.52 | 3.35 | 27.28 | 20,622,840 | 16,608 |

The optimizer shortened one reduction. These results depend on how often
the reduction reaches a nonzero value early. The same pass selected zero
reductions on Go and the default generated C matched the frame-placement
version byte for byte. The Go gap remains.

## Checked arithmetic in callers

[Paired Python-policy data](inline-arithmetic) use `--case go --case primes
--mode python --rounds 12`. Only the Python runtime header changed.
In Go, disassembly previously showed 24 calls to int_add, six to int_sub and
two to int_mul. After splitting out the GMP cases only the wide helpers
remain out of line. Go file size grew from 48,152 to 48,200 bytes.

| Input | First native ms | Candidate ms | Codon ms | Prior instructions | Candidate instructions |
| --- | ---: | ---: | ---: | ---: | ---: |
| Go | 1,823.39 | 1,527.94 | 1,219.01 | 7,747,505,059 | 6,523,024,521 |
| Primes | 81.97 | 8.07 | 35.99 | 94,854,019 | 74,426,344 |

The prior instruction counts use each workload's last measured revision
before the split. The paired timing baseline remains the first native build,
so its gap includes earlier changes. In both workloads the new binary beat
the first native build 12/12. It beat Codon 12/12 for primes and 0/12 for
Go. The wide and small integer differential tests and native sanitizer suite
passed again. The wrapping implementation does not include this header.

## Definite presence

[Go with presence analysis](presence-checks) uses the paired comparison
with `--case go --rounds 6`. Every run returned 3162. All 21 globals,
two defaults and 17 of 33 field slots now omit presence flags. Sixteen
fields keep them. Run `imre plan FILE --dump` to inspect each slot.
The results predate a change to the error label for a deleted module
name. Neither Go binary contains such a read.

| Policy | First native ms | Candidate ms | Codon ms | Wins vs Codon | Candidate instructions | File bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Python | 2,267.65 | 1,565.57 | 1,464.18 | 3/6 | 5,881,894,820 | 43,552 |
| wrap64 | 1,749.29 | 1,411.74 | 1,532.15 | 2/6 | 4,793,975,890 | 30,008 |

Relative to the last generated code for each policy this removes 641,129,701
and 630,488,925 simulated instructions respectively. Codon executed
4,495,564,052. A lower wrapping wall median with only two paired wins is
inconclusive. The machine showed considerable timing variability while
Rust checks ran on other cores. See raw per-round samples in the table's
linked directory.

## Black source graph and recursive effects

[Six paired samples](paired_effects.json) compare the source module build
`483ad3404` with the same driver and the new effect analysis, before line
indexing. The probe uses unmodified Black 26.12.0 and `fast=False`.
CPython 3.14.5 printed `x = 1` followed by two newlines. Both Imre
revisions **failed to compile Black**. Only the package source directory
was supplied to Imre. Each analyzer reported 1,723 unresolved sites.
The 8,708,898 bytes of dumped facts including effects and the normalized
diagnostics matched. The Go fact dumps also agreed.

| Median | Before | After |
| --- | ---: | ---: |
| Analysis time | 24.329 s | 1.030 s |
| Whole command | 26.806 s | 4.141 s |
| Peak RSS | 49,996 KiB | 50,272 KiB |
| Block transfers | 1,368 | 694 |

All six pairs improved in both timings. These are fresh processes, edit
profile, fixed core and alternating order. There were concurrent jobs on
other cores and considerable variation. The change removed repeated
callee effect merging from the value propagation queue. An exploratory
Callgrind run of the earlier `format_str` probe counted 49,456,860,890
instructions inclusive in Solver::observe out of 55,570,454,257 for the
process. This explains the choice of optimization. Different probe and
graph revisions make that run unsuitable as a timing baseline.

Use the distributions listed in the JSON inside a directory of Python
sources. Each invocation also verifies the driver with the host Python.

```sh
taskset -c 3 python3.14 -B benchmarks/rewrite/black_graph.py \
    --site "$SITE" --time "$TIMER" --before "$BEFORE" --after "$AFTER" \
    --rounds 6 --output paired_effects.json
```

## Bulk source diagnostics

Adding `-I "$STDLIB"` after the site path for the Black probe exposed
an expensive source-position lookup. In a pair of exploratory `inspect`
runs the same 12,856 pending diagnostics and summary were emitted byte
for byte. Wall times were 34.64 s and 12.28 s, of which frontend and
verification occupied 12.30 s and 10.91 s. Diagnosis and other work
therefore fell from about 22.34 s to 1.37 s. Each affected file now gets
one line index. The source graph had 11,946 functions and 1,488 classes.
The corresponding `analyze` runs emitted the same 2,877 unresolved
diagnostics. These individual measurements overlapped the graph profile.
This probe used a normal search path for the standard library, which
misses protected modules such as `types`.

### Callgrind on the paired source graph

[Both exact binaries](effects_callgrind.json) from the six-pair study
were profiled with Callgrind 3.24.0 on CPU 4. The driver, site and compiler
hashes match the timing study. Both commands exited 1, with matching
diagnostics after excluding timing lines and sorting. This measures
compilation up to rejection. It cannot estimate formatting performance.

| Inclusive instructions | Before | After |
| --- | ---: | ---: |
| Whole command | 59,896,489,156 | 5,092,448,348 |
| Analysis | 56,141,535,635 | 1,358,469,191 |
| Source frontend | 1,536,956,297 | 1,536,664,338 |
| Verification | 842,013,539 | 842,054,437 |
| Reporting | 1,736,555,750 | 1,736,358,294 |

The old observation merge consumed 53,636,333,005 instructions inclusive.
Propagating effects across the condensed graph consumes 118,068,320.
The total falls by 91.5%. After this change reporting accounted for
34.1% of the command, nearly all in source position calculation.
This profile precedes the line index change. Inclusive costs can overlap.

```sh
for version in before after
do
    compiler="$BEFORE"
    if test "$version" = after; then compiler="$AFTER"; fi
    status=0
    IMRE_TIMINGS=1 taskset -c 4 valgrind --tool=callgrind \
        --log-file="$version.log" --callgrind-out-file="$version.cg" \
        "$compiler" analyze "$PWD/benchmarks/rewrite/black_entry.py" -I "$SITE" \
        >"$version.out" 2>"$version.err" || status=$?
    test "$status" = 1 || exit 1
    tail -n +3 "$version.err" | LC_ALL=C sort >"$version.sorted"
    callgrind_annotate --threshold=100 --auto=no --inclusive=yes \
        "$version.cg" >"$version.inclusive"
done
cmp before.sorted after.sorted
```

## Inheritance regression check

At the C3 integration checkpoint both Go modes returned 3162. The table
compares the new executable with the [definite presence](#definite-presence)
binary in each mode. Rebuild with the same Go input and Clang from that
study, then use `objcopy -O binary --only-section=.text app text.bin` and
`sha256sum text.bin`. Old and new hashes agree within each mode.

| Policy | Earlier bytes | New bytes | SHA-256 of .text in both |
| --- | ---: | ---: | --- |
| Python | 43,552 | 43,576 | `1d12c2ac09390f0f1531c721a89baa5aa8619c9b04ce41995194b53377f79145` |
| wrap64 | 30,008 | 30,024 | `991cc071632f2e1026f1cb2518878db8eda1eae89fb4ce147a35b34df609e670` |

The ELF string table grew and the build ID changed. Raw images from
`objcopy -O binary --remove-section=.note.gnu.build-id --strip-all`
also matched. No timing improvement is claimed.

## Native call contexts

[Raw samples and profiles](call-contexts) for `ddd75899a` use the
[frame placement command](#frame-placement) with 12 rounds. The input,
Clang, candidate and paired baseline hashes are in the summaries. Both
batches use the same Codon binary for a given workload. Each execution
matches the reference answer. The comparison is only meaningful on these
inputs, where Codon's integer semantics give that answer.

| Input | Policy | First native ms | Candidate ms | Codon ms | Median paired candidate / Codon | Wins | Candidate instructions | Bytes | Peak KiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Go | Python | 1,801.70 | 1,415.79 | 1,223.77 | 1.136 | 2/12 | 5,397,809,944 | 43,608 | 2,944 |
| Go | wrap64 | 1,518.31 | 1,206.93 | 1,164.44 | 1.042 | 3/12 | 4,326,053,682 | 30,056 | 2,816 |
| Primes | Python | 82.39 | 7.54 | 36.67 | 0.210 | 12/12 | 74,426,437 | 21,584 | 1,280 |
| Primes | wrap64 | 29.90 | 4.95 | 52.01 | 0.123 | 12/12 | 20,619,887 | 16,608 | 640 |

The compiler separates the updating and read-only families of
`Square.find` and `Square.remove`. Two further calls reuse an existing
implementation. This saves 484,084,876 instructions in Python mode
and 467,922,208 in wrapping mode against [definite presence](#definite-presence).
The wrapping version now executes fewer instructions than Codon while
losing nine of twelve pairs on wall time. Timings include process startup.
The median *kernel* ratios are 1.146 and 1.047 on Go, 0.197 and 0.111 on
primes. All ratios are medians of per-round quotients.

## Reusing verification across context changes

[Six alternating pairs](paired_verification.json) compare the compiler
at `ddd75899a` with a verified program and sparse frame allocation. Unlike
the earlier effects comparison, these runs include a CPython 3.14.5
standard library. The harness fingerprints its 1,050 Python files and
the 133 package files separately. Each invocation starts a new process.
The two 33,767,213-byte analysis dumps and normalized diagnostic sets
including multiplicities match. There are still 1,264 unresolved sites.

| Median | Before | After |
| --- | ---: | ---: |
| Analysis including context changes | 4.210 s | 2.850 s |
| Whole command | 6.622 s | 5.051 s |
| Peak RSS | 179,354 KiB | 160,236 KiB |

```sh
STDLIB=$(python3.14 -IB -c 'import sysconfig; print(sysconfig.get_path("stdlib"))')
taskset -c 4 python3.14 -B benchmarks/rewrite/black_graph.py \
    --before "$BEFORE" --after "$AFTER" --site "$SITE" --stdlib "$STDLIB" \
    --time "$TIMER" --output paired_verification.json --rounds 6
```

These results describe compiler work up to rejection. Unmodified Black
ran only in the CPython reference step.

## Cursor bounds

[Raw data](loop-limits) for `fd8e7f399` were collected the same way as
[native call contexts](#native-call-contexts). The Go Python binary
shrinks by 4,144 bytes and executes 164,344,143 fewer instructions.
The other three binaries are byte-identical to the corresponding call
context binaries. The small changes in their instruction counts and the
larger timing changes illustrate run-to-run variability.

| Input | Policy | First native ms | Candidate ms | Codon ms | Wall wins | Kernel wins | Candidate instructions | Bytes | Peak KiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Go | Python | 1,678.35 | 1,184.93 | 1,103.04 | 1/12 | 1/12 | 5,233,465,801 | 39,464 | 2,944 |
| Go | wrap64 | 1,368.82 | 1,085.75 | 1,106.45 | 7/12 | 6/12 | 4,326,042,891 | 30,056 | 2,816 |
| Primes | Python | 78.19 | 7.82 | 34.18 | 12/12 | 12/12 | 74,426,494 | 21,584 | 1,280 |
| Primes | wrap64 | 60.02 | 8.42 | 67.53 | 12/12 | 12/12 | 20,616,860 | 16,608 | 640 |

Neither Go policy has demonstrated a reliable wall-time win.

## Compact effects and dense dependency cells

Two independent six-pair comparisons use the same driver and roots as
[verification reuse](#reusing-verification-across-context-changes). Each
starts from the loop-bounds compiler. The first measures compact effects
alone. The second also changes the work queue, subscriber storage and
abstract memory lookup. The host was faster in the second batch, so the
differences between rows do not isolate the effect of the second change.

| Batch | Analysis before → after | Command before → after | Peak KiB before → after |
| --- | ---: | ---: | ---: |
| [Compact effect sets](paired_effect_bits.json) | 3.662 → 2.771 s | 6.798 → 6.216 s | 160,148 → 160,446 |
| [Both changes](paired_effect_cells.json) | 2.561 → 1.115 s | 4.415 → 2.982 s | 160,232 → 154,832 |

Both comparisons retained the same complete analysis dump and diagnostics,
including the 1,264 unresolved sites. Compact effects saved analysis time
in five of six pairs. The combined change saved analysis time in all six.

### Black compiler profile with a standard library

Use the exact compilers from [the combined comparison](paired_effect_cells.json)
and the earlier Callgrind command, adding `--stdlib "$STDLIB"` and pinning
the process to CPU 2. Both Valgrind 3.24.0 runs reported its brk segment
limit. Both commands completed with the expected rejection, the same
sorted diagnostic multiset and identical analysis summaries. These are
guest instruction counts. Inclusive rows overlap.

| Region | Before | After |
| --- | ---: | ---: |
| Whole command | 24,181,500,655 | 13,452,398,441 |
| Frontend compile_path | 6,324,925,442 | 6,325,452,251 |
| IR verification | 1,656,960,937 | 1,656,881,339 |
| Solve | 15,743,812,564 | 5,013,747,671 |
| Call graph effect propagation | 8,256,897,560 | 496,298,438 |
| Block evaluation | 7,010,226,395 | 3,994,181,523 |
| Fact publication | 3,055,212,873 | 1,334,841,599 |

The total fell by 44.4%. The frontend now represents 47.0% of this command.
The detailed effect comparison should use `callgrind_annotate --auto=no
--inclusive=yes --threshold=100` and select the function for the
condensation graph's `propagate` method. The identically named solver
function includes nearly the entire solve.

## Closure storage

The [factory probe](kernels/captures.py) compares `ca9a165b8` with the
single-store and direct-environment changes. Use CPython 3.14.5, Clang
18.1.8 and Valgrind 3.24.0. Point BEFORE and AFTER at the two Imre builds.
Set TIMER to GNU time. The driver checks each result against CPython,
times alternating process pairs and collects a separate Callgrind run.

```sh
for k in read write
do
  taskset -c 4 "$PY314" -B benchmarks/rewrite/paired_native.py \
    --timer "$TIMER" --before "$BEFORE" --after "$AFTER" \
    --source benchmarks/rewrite/kernels/captures.py --clang "$CLANG" \
    --output "$OUT/$k" --rounds 24 -- 600000 "$k"
done
```

| Operation and policy | Median process ms | Median timed ms | Whole process guest instructions | Faster pairs by process |
| --- | ---: | ---: | ---: | ---: |
| [Read, Python](closure-storage/read/python/summary.json) | 22.48 → 4.02 | 20.01 → 1.84 | 198,548,851 → 26,570,396 | 24/24 |
| [Read, wrap64](closure-storage/read/wrap64/summary.json) | 19.47 → 2.40 | 17.35 → 0.37 | 169,613,037 → 4,751,756 | 24/24 |
| [Write, Python](closure-storage/write/python/summary.json) | 30.21 → 13.34 | 28.01 → 11.08 | 278,898,959 → 125,886,804 | 24/24 |
| [Write, wrap64](closure-storage/write/wrap64/summary.json) | 27.04 → 11.71 | 24.98 → 9.65 | 239,614,925 → 94,902,548 | 23/24 |

Each row uses 600,000 factories. In both policies the read case went
from 1,199,999 attributed `GC_malloc` calls to zero. The counter pair
went from 1,799,999 to 599,999, consistent with one shared mutable cell
per pair. Direct call counts can miss a first call via the dynamic
resolver. Do not add nested `GC_malloc_kind` calls. The short timings
are sensitive to process startup, host load and timer resolution. These
measure a compiler transformation on two focused kernels. Neither is
part of the Codon results.

## Contiguous simulation state refill

Use `95feb8047` with the same command and saved first-native baseline as
the [loop results](loop-limits/go/python/summary.json), `--case go --rounds 12`.
Both policies returned 3162. Native differential coverage also compares
640 groups of full-width, floating point and stepped draws for each of
six signed seeds with CPython 3.14.5, including the refill boundaries.

| Policy | Imre ms | Codon ms | Wins by process / timed region | Guest instructions | Binary bytes | Peak KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Python](contiguous-refill/go/python/summary.json) | 1,215.3 | 1,145.1 | 1/12, 1/12 | 5,051,862,862 | 43,568 | 2,944 |
| [wrap64](contiguous-refill/go/wrap64/summary.json) | 1,151.8 | 1,134.2 | 7/12, 6/12 | 4,144,475,229 | 30,064 | 2,816 |

The new refill exposes contiguous loads and stores to Clang. In both
profiles `draw32` self instructions fell from 460,354,509 to 278,767,785.
The Python binary grew from 39,464 bytes. List storage still recorded
527,000 `GC_realloc` calls per process. The two batches were run under
different host load. Neither policy demonstrates a clear runtime win
against Codon.

## Range and comprehension allocation

At `af10c449d` exact range materialization and capped list-builder
estimates replaced a series of resizes. Repeat the previous comparison,
with fresh output and the same first-native baseline. CPython, both
candidates, both baselines and Codon returned 3162.

| Go policy | Imre ms | Codon ms | Process / timed wins | Guest instructions | Bytes | Peak KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Python](range-builder/go/python/summary.json) | 1,089.23 | 1,050.28 | 3/12, 3/12 | 4,692,414,720 | 43,600 | 2,560 |
| [wrap64](range-builder/go/wrap64/summary.json) | 1,017.83 | 1,051.55 | 10/12, 9/12 | 3,848,377,792 | 30,096 | 2,304 |

Both policies recorded 123,000 calls to `GC_realloc`, down from 527,000.
Initial reservations leave the direct allocation count unchanged. A single
small margin in relaxed mode needs confirmation. Default Imre still
lost the comparison. Other compiler jobs shared the machine during
measurement. Raw [Python samples](range-builder/go/python/samples.json)
and [wrap64 samples](range-builder/go/wrap64/samples.json) include all
orders and the baseline in each trial.

## First Fannkuch result in the rewrite

Run the reference `integer_modes.py` invocation above with
`--case fannkuch` and the same staged upstream Python on every backend.
For the rewrite omit `--runtime`. Use an even 12 rounds. Both experiments
verified `Pfannkuchen(9) = 30` against CPython, including the portable
Codon build used for Callgrind. Raw clocks in the reference and rewrite
batches differ substantially. Compare medians only within a row.

| Experiment | CPU | Imre ms | wrap64 ms | Codon ms | Imre instructions | wrap64 instructions | Codon portable instructions |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| [Reference](baseline-fann/fannkuch/summary.json) | 2 | 64.65 | 67.24 | 115.47 | 440,075,890 | 440,080,375 | 282,636,424 |
| [First rewrite](sequence-fann/fannkuch/summary.json) | 4 | 167.45 | 112.51 | 73.93 | 1,667,153,842 | 725,508,936 | 282,635,731 |

The first rewrite loses in both policies. The reference had a stack
buffer in its reduction and a reciprocal table. The new profiles each
record 1,451,522 calls to `GC_malloc_kind`. The code makes two headers
and two buffers per permutation. The default representation also pays
wide checks on element loads, arithmetic, indexes and swaps. See
[reference](baseline-fann/fannkuch/samples.json) and
[rewrite](sequence-fann/fannkuch/samples.json) sample orders and times.

## Lists returned into caller storage

Repeat `compare.py` with `--base "$SEQUENCE_FANN" --apps "$APPS"
--case fannkuch --rounds 18`. SEQUENCE_FANN is the complete
`integer_modes.py` output at `af207e623`. APPS holds the staged
upstream files used there. CPU 4, input 9, same result 30 throughout.

| Mode | Before ms | After ms | Codon ms | Won vs before | Won vs Codon | Instructions after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Python](list-destinations/fannkuch/python/summary.json) | 187.88 | 137.61 | 78.76 | 16/18 | 0/18 | 1,375,484,824 |
| [wrap64](list-destinations/fannkuch/wrap64/summary.json) | 208.01 | 139.81 | 117.15 | 16/18 | 5/18 | 510,723,213 |

In both cases `GC_malloc_kind` calls dropped from 1,451,522 to two.
The 512-byte destination supplies 32 full Python integers or 64 words
and the temporary literal occupies a separate local buffer. Every larger
length still has a managed path. Cross-policy times here have high noise.
The same Codon program took 49% longer during the second batch.

## Small factorials

Run `paired_native.py` as for closure storage on CPU 4 with
`--source "$APPS/fannkuch/python.py" --output "$OUT/cases" --rounds 18 -- 9`.
Compare `aab6e8cf0` with the table change. Both programs print 30.
The default median fell from 131.93 to 122.64 ms with 16/18 wins.
Callgrind fell from 1,375,462,588 to 1,197,776,787 instructions in
[Python mode](small-factorials/cases/python/summary.json).
In [wrap64](small-factorials/cases/wrap64/summary.json) the difference
was 84.07 to 83.32 ms with 10/18 wins. Instructions fell from 510,726,732
to 473,346,897 but the binary grew by 4,144 bytes. Neither result
establishes a win over another compiler.

## Guarding monotone bounds

Repeat the preceding comparison with `--mode python`, comparing
`6d5394d33` and the guarded continuation. With input 9 the compiler
uses one guard, a typed helper version and a general residual path,
adding 290 analysis rows. The [record](bounded-guard/cases/python/summary.json)
shows 1,197,776,750 → 1,057,704,886 guest instructions, 120.27 →
117.17 ms process median and 13/18 wins, at a binary cost of 4,096 bytes.
This measures only the guard and induced specialization. The unknown
maximum for updated list elements still forces a wide list.

## Bounded updates to mutable lists

Repeat the list destination experiment on CPU 4 with the same binaries,
input 9 and 18 interleaved samples per policy. Every executable returns
30. The guarded producer has a maximum of 20 × 19 inner turns, with an
independent initial bound of 20! − 1. The update proof admits word
elements through the call and tuple swaps. The other path remains wide.

| Mode | First rewrite ms | Current ms | Codon ms | Wins vs first | Wins vs Codon | Current instructions |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Python](list-bounds/fannkuch/python/summary.json) | 169.30 | 91.79 | 76.13 | 18/18 | 4/18 | 647,108,726 |
| [wrap64](list-bounds/fannkuch/wrap64/summary.json) | 119.82 | 86.53 | 79.99 | 17/18 | 4/18 | 473,349,739 |

The previous default instruction count was 1,057,704,886 in the guard
experiment. The wall time columns compare the first rewrite with the
cumulative changes. The list proof is off for wrap64. Both modes still
lose to Codon here.

## Comparison bounds across loop edges

Repeat `paired_native.py` on Fannkuch input 9 with `--mode python`
and `--rounds 24`. Compare `a018c6690` with guarded comparisons.
[Paired data](comparison-cuts/cases/python/summary.json) show median
process times 134.09 → 125.57 ms with 18/24 wins. The same two
executables differ by 647,111,961 → 475,955,389 guest instructions.
Both occupy 25,960 bytes and peak at 1,280 KiB in the separate RSS run.
This run compares default Imre revisions only. The machine was slower
than in the preceding batch. Use paired samples within a batch.

## Spectral norm with typed cursors

Stage the serial Python sources with the pinned Codon suite and run
the same integer-mode harness with `--case spectral_norm --rounds 12`,
CPU 4. The [raw measurements](cursor-initial/spectral_norm/summary.json)
use the same Python source digest on all backends. All paths returned
`127974219556.68478`. The CPython 3.14.5 reference ran once in 43.78 s.
[Interleaved samples](cursor-initial/spectral_norm/samples.json) include
process and program timings. The compiler snapshot was taken before
the additional step-payload verifier check.

| Mode | Median wall ms | Median program ms | Guest instructions | Peak KiB | Bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Python | 1376.03 | 1373.35 | 17,920,276,608 | 1536 | 21928 |
| wrap64 | 690.62 | 685.82 | 7,786,831,360 | 1408 | 20904 |
| Codon | 493.59 | 478.04 | 5,117,027,458 | 8076 | 28848 |

The instruction column uses the portable Codon build, other Codon
columns the ordinary release. Each Imre mode reached 16,199 calls to
GC_malloc_kind, compared with 4,004 in the portable program. Calls to
nested APIs overlap. The initial default binary still uses wide checks
on the integer denominator inside the matrix-vector products.

## Sequence lengths in the matrix loop

Run `compare.py` on CPU 4 with `--case spectral_norm --rounds 12`,
`--base` set to the complete typed cursor run and `--apps` set to
the same source directory. Lengths travel through two list builders,
two list copies and the helper calls. The matrix calculation now has
seven native integer operations and no checked integer operations.
This measurement precedes enabling the builder proof under wrap64,
where ordinary integer operations already use words.

| Policy | First ms | Current ms | Codon ms | Wins vs first | Wins vs Codon | Instructions |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Python](list-lengths/spectral_norm/python/summary.json) | 1351.25 | 660.54 | 480.90 | 12/12 | 0/12 | 7,786,828,503 |
| [wrap64](list-lengths/spectral_norm/wrap64/summary.json) | 716.96 | 723.35 | 559.74 | 8/12 | 1/12 | 7,786,853,034 |

The default executable fell from 21,928 to 20,904 bytes and no longer
links GMP. Allocations remained unchanged. Both modes have substantial
distance left to cover relative to the portable instruction count.

## Signedness and division

Repeat the typed cursor comparison with `--rounds 18`. The physical
plan can select unsigned floor division for proven nonnegative words
and omit a float division zero check for a proven nonzero denominator.
Disassembling the positive integer quotient by two shows a logical
shift with no signed correction. Each candidate retained the reference
output. Process medians in milliseconds follow.

| CPU | Policy | Cursor baseline | Current | Codon | Wins vs Codon | Guest instructions |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 4 | [Python](division-proof/spectral_norm/python/summary.json) | 1471.19 | 415.31 | 546.67 | 17/18 | 3,609,101,367 |
| 4 | [wrap64](division-proof/spectral_norm/wrap64/summary.json) | 642.70 | 369.53 | 479.50 | 18/18 | 3,609,097,106 |
| 3 | [Python](division-crosscpu/spectral_norm/python/summary.json) | 6336.09 | 1308.77 | 1767.50 | 16/18 | — |
| 3 | [wrap64](division-crosscpu/spectral_norm/wrap64/summary.json) | 2983.18 | 1402.37 | 2099.36 | 17/18 | — |

CPU 3 used `--skip-instructions`. The four candidate executables have
identical `.text` sections (SHA-256 prefix `73a409f860e98` from
`objcopy -O binary -j .text`). The differences between policy rows
illustrate host variation. Compare paired measurements within each row.

## Read-only views and the recovery checkpoint

Supply `--previous` with the division comparison output on CPU 4 to
pair a new build with that candidate. The harness checks source, policy,
arguments, result, compiler driver and both saved executable digests.
On spectral norm, forwarding copies used only for length reduces calls
to GC_malloc_kind from 16,199 to 8,199 and executable size from 20,904
to 16,808 bytes. The CPU samples give little evidence for a time gain
over the division change alone.

| Policy | Division ms | Current ms | Codon ms | Wins vs division | Wins vs Codon | Instructions |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Python](borrow-views/spectral_norm/python/summary.json) | 429.09 | 414.91 | 545.59 | 10/18 | 18/18 | 3,587,891,168 |
| [wrap64](borrow-views/spectral_norm/wrap64/summary.json) | 399.44 | 401.54 | 518.21 | 10/18 | 17/18 | 3,587,895,063 |

A separate [recovery checkpoint run](baseline-spectral/spectral_norm/summary.json)
used the initial harness on CPU 2 with the preserved compiler, runtime and
same sources (`--case spectral_norm --rounds 12`). Its default and wrap64
medians were 155.39 and 140.46 ms against 2077.41 ms for Codon. Compare
instruction counts across these batches. The old compiler required
350,620,063 and 310,099,982 instructions respectively. Its repeated
reduction pass could reuse a private invariant computation across the
outer loop. The view optimization still repeats that work 100 times.

## Repeating a private scalar computation

Keep the original 100-turn sources and run `compare.py` with
`--case spectral_norm --rounds 18`, the complete typed cursor
`--base` and the read-only views output as `--previous`. Each row won
18/18 process pairs against each comparator and printed the original
answer. CPU 3 used `--skip-instructions`. Medians are in milliseconds.

| CPU | Policy | Views | Current | Codon | Current program | Codon program |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 4 | [Python](repeat-regions/spectral_norm/python/summary.json) | 362.31 | 6.01 | 494.94 | 3.82 | 485.66 |
| 4 | [wrap64](repeat-regions/spectral_norm/wrap64/summary.json) | 372.62 | 5.69 | 496.35 | 3.76 | 488.75 |
| 3 | [Python](repeat-core3/spectral_norm/python/summary.json) | 501.24 | 8.68 | 688.80 | 4.94 | 673.00 |
| 3 | [wrap64](repeat-core3/spectral_norm/wrap64/summary.json) | 521.04 | 7.48 | 681.98 | 5.16 | 673.15 |

The default path took 36,507,361 guest instructions, wrap64 took
36,507,164. Both reached 81 calls to GC_malloc_kind and peaked at
1,280 KiB. Executables grew to 20,904 bytes. The source repeats an
identical private computation 100 times. Imre computes it once and
still performs all 100 ordered additions. The speed ratio here will
not generalize to varying inputs.

**Control with no reuse.** In a separate staging directory, replace
only `bench_spectral_norm(100)` with `bench_spectral_norm(1)` in both
`spectral_norm/python.py` and `spectral_norm/codon.py`. Verify identical
files and use `integer_modes.py --apps DIR --case spectral_norm --rounds 30`.
All three outputs matched CPython byte for byte (`1279742195.5668461`).
Each Imre policy won all 30 wall pairs on both CPUs. The table shows
program medians and wins, excluding process startup.

| CPU | Python ms | wrap64 ms | Codon ms | Python wins | wrap64 wins |
| --- | ---: | ---: | ---: | ---: | ---: |
| [4](spectral-single/spectral_norm/samples.json) | 3.54 | 3.59 | 4.53 | 29/30 | 29/30 |
| [3](spectral-single-b/spectral_norm/samples.json) | 5.28 | 4.93 | 6.25 | 22/30 | 28/30 |

The first control preceded the extension to unchanged loop inputs.
The second used the same compiler as the full comparison, with
36,508,099 and 36,508,260 instructions against 64,339,406 for portable
Codon. Separate per-run timings, compiler digests and RSS probes are
provided alongside the samples.

## Float record baseline

Run the upstream serial float source with `integer_modes.py` and
`rewrite/compare.py` using `--case float --rounds 6`, the saved
reference compiler and runtime for the former, and the latter's
`--base` set to the first result directory. Both programs take the
same `--apps` directory. Compare every coordinate byte for byte to
CPython 3.14.5 and check the positive timing line separately. No change
to the ten million input count or the ordered floating-point operations.

[Baseline](baseline-float/float/summary.json) and CPU 4 paired samples
from the first working protocol implementation, before the final print
delimiter check. Times are wall medians in ms. Both policies had a
16,936 byte executable and peak RSS of 496,640 KiB.

| Policy | Saved Imre | Rewrite | Codon | Rewrite wins vs Codon | Rewrite instructions |
|---|---:|---:|---:|---:|---:|
| [Python](protocol-dispatch/float/python/samples.json) | 254.95 | 1492.10 | 1341.77 | 2/6 | 5,737,026,494 |
| [wrap64](protocol-dispatch/float/wrap64/samples.json) | 383.13 | 2105.55 | 2076.19 | 4/6 | 5,736,975,187 |

The host was shared with verification. The two series have identical
candidate executable hashes. Substantial changes across series affect
the baseline and Codon as well. Compare within a series. Neither is an
established win. Both traces report 10,000,003 calls to `GC_malloc`.
Do not add the nested allocator counts. The pre-rewrite compiler
streamed this input with 1,818,236,318 instructions in default mode and
3,232 KiB peak RSS. Portable Codon retired 5,650,273,916 instructions
under Callgrind. Ordinary release Codon used 502,472 KiB. CPython
used 2,045,824 KiB.

## Private record streaming

Use the float baseline above with `--rounds 12` for the first pass,
then `--rounds 18` on CPU 4 and `--rounds 12 --skip-instructions` on
CPU 3 for the final pass. Each row measures a separate paired series
in wall milliseconds. Every result in each series matched the CPython
coordinate string. Compare within rows because host load varies.

| CPU | Policy and data | Saved Imre | Rewrite | Codon | Wins vs saved | Wins vs Codon | Instructions |
|---|---|---:|---:|---:|---:|---:|---:|
| 4 | [First Python](stream-first/float/python/summary.json) | 213.76 | 290.70 | 1217.54 | 1/12 | 12/12 | 2,311,708,507 |
| 4 | [First wrap64](stream-first/float/wrap64/summary.json) | 200.78 | 294.33 | 1171.92 | 0/12 | 12/12 | 2,311,708,798 |
| 4 | [Python](stream-local/float/python/summary.json) | 200.68 | 199.49 | 1040.17 | 9/18 | 18/18 | 1,788,533,761 |
| 4 | [wrap64](stream-local/float/wrap64/summary.json) | 204.80 | 206.48 | 1058.04 | 4/18 | 18/18 | 1,788,530,718 |
| 3 | [Python](stream-local-core3/float/python/summary.json) | 306.03 | 302.23 | 1592.21 | 5/12 | 12/12 | — |
| 3 | [wrap64](stream-local-core3/float/wrap64/summary.json) | 477.35 | 519.32 | 3438.74 | 3/12 | 12/12 | — |

The first wrap64 timing overlapped a separate short development run
on CPU 4. Use the last four rows for the comparison. The final
executables are byte-identical across integer policies. Each is 16,888
bytes before shared dependencies and used 1,152 KiB peak RSS. This
restores the saved compiler's approximate throughput. There is no
consistent speed advantage against that compiler. Against the initial
rewrite the profile fell from 5.74 billion to 1.79 billion instructions
and calls at the `GC_malloc_kind` layer fell from 10,000,007 to four.
The optimized plan has one managed seed and one frame row. On this
target `nm -D` shows `sincos` after disabling math errno. Inspect
the optimized LLVM loop with `--emit-llvm`. It still checks the divisor.

The following optional probe checks the system libm directly on GNU/Linux.

```sh
clang -O3 -fno-fast-math -Wall -Wextra -Werror benchmarks/rewrite/trig_probe.c -lm -o /tmp/imre-trig-probe
/tmp/imre-trig-probe
```

On glibc 2.41 all ten million indices, quadrant neighbors and finite
values among ten million sampled bit patterns agreed bit for bit.
Run `tests/rewrite/native.py --case stream-math --case transcendental-pair`
with the usual compiler and Clang flags for the CPython comparisons.

## Go source attribution

Use the [source attribution procedure](../PROFILING.md#source-attribution-in-the-rewritten-compiler)
on the Go input from the first native checkpoint. Repeat in a fresh
directory with `-C int-overflow=wrap64` on both builds. Clang 18.1.8
and Valgrind 3.24.0, Linux x86-64, CPU 4. Both modes printed 3162.
Both line-table builds had byte-identical machine code to the ordinary
build of that policy. The separate frame-pointer profiles retired
4,933,839,410 and 4,124,815,157 instructions, so they would overstate
the release work. These are instrumented instruction counts.

| Mode | Total | External | Executable | Mapped Python operations | Of which via inline callers | Unmapped executable |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Python](go-source/python/summary.json) | 4,682,909,233 | 640,056,071 | 4,042,853,162 | 2,154,224,270 | 472,720,631 | 1,888,628,892 |
| [wrap64](go-source/wrap64/summary.json) | 3,843,542,001 | 599,247,394 | 3,244,294,607 | 1,934,980,865 | 442,004,861 | 1,309,313,742 |

The [default](go-source/python/locations.tsv) and
[wrap64](go-source/wrap64/locations.tsv) operation tables identify
727,841,194 and 608,141,559 instructions attributed to loads.
One specialized read of `Square.reference` accounts for 100,316,688
in each run. This includes the readiness guard. Hash membership in
`ZobristHash.dupe` accounts for 100,413,855 in the default run.
In `Board.useful` another 141,740,508 default instructions have
the generated line for the integer comparison helper and no precise
operation association. The [Python](go-source/python/inline.folded)
and [wrap64](go-source/wrap64/inline.folded) paths preserve this
distinction. The two traces each counted 678,664 calls to
`GC_malloc_kind` and 123,000 calls to `GC_realloc`. Internal allocator
entry points overlap. Do not sum them to estimate objects allocated.

## Go comparisons and countdown bounds

The ordinary [mapped baseline](go-mapped/go/python/summary.json)
is from 6f2b62401. The [predicate experiment](go-predicates/go/python/summary.json)
also includes independent widening budgets and zero-test refinement.
[Word conversions](go-hotpath/go/python/summary.json) additionally move
wide float conversion work out of the immediate paths. Use the earlier
`compare.py` recipe with the first native baseline, `--case go`, CPU 4
and an untouched source tree. Use six rounds for the initial build
and twelve with `--previous` pointing to the preceding experiment
directory thereafter. The last run uses only `--mode python` since
the edited helpers are absent in wrapping builds. Each row reports
its own interleaved comparison, process wall times and a separate
Callgrind execution. Every checksum was 3162.

| Change | Integer policy | Prior ms | Current ms | Codon ms | Wins vs prior | Wins vs Codon | Instructions | Bytes | Peak KiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Predicates and bounds | Python | 1074.66 | 1063.01 | 1022.89 | 6/12 | 4/12 | 4,633,923,773 | 39,496 | 2,560 |
| Predicates and bounds | wrap64 | 1003.06 | 925.42 | 1049.44 | 9/12 | 12/12 | 3,843,599,859 | 30,048 | 2,304 |
| Word conversions | Python | 1057.33 | 1054.37 | 1032.35 | 6/12 | 4/12 | 4,491,255,956 | 43,624 | 2,176 |

Default instructions fell from 4,682,955,167 by 4.1%. The last step
increased executable size by 4,128 bytes. Neither step demonstrated
a reliable default wall-time win. Wrapping instructions barely moved
from 3,843,582,362. The large timing swing there calls for repetition.
All three candidates kept the same counts of calls to the four tracked
collector allocation functions as their respective baseline.

## Binary64 proof on Go and Black

Repeat the preceding 12-round Go comparison with the word-conversion
build for [Python](go-real/go/python/summary.json) and the predicate
build for [wrap64](go-real-wrap/go/wrap64/summary.json). These are
separate invocations. Each uses `--mode` and its own output directory.
The random index can be truncated directly in both policies. The largest
possible product of a random draw and a nonnegative word converted to a
double is 2^63 minus 1024, even allowing the length to round up to 2^63.
All runs returned 3162.

| Policy | Prior ms | Current ms | Codon ms | Wins vs prior | Wins vs Codon | Instructions | Bytes | Peak KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Python | 1035.80 | 1029.82 | 1030.81 | 5/12 | 7/12 | 4,285,620,244 | 35,352 | 2,432 |
| wrap64 | 921.82 | 924.92 | 1000.11 | 8/12 | 11/12 | 3,789,017,578 | 30,048 | 2,304 |

The default process median is effectively tied. In-program timing
slightly favors Codon, 1022.11 versus 1024.91 ms. The wrapping build
won 11/12 pairs against Codon by either measure. For default integers
20,200 calls shifted from traced to atomic allocation, with unchanged
counts of reallocations and allocation-kind calls. No reference counting
is involved.

The [development graph probe](black-real-first.json) used
`black_graph.py` with the standard library and six pairs. The initial
analysis experiment added a field to the debug format. The strict
comparison correctly reported a different dump. Only that field differed.
Removing the 43,403 printed real enclosures from the new dump in a
separate comparison recovered the old bytes, including the statistics.
24 enclosures were finite. Both builds produced 875 diagnostics with the
same digest, and reached 303 of 12,216 functions. Peak RSS moved from
185,218 to 185,410 KiB. Analysis moved from 1,324 to 1,367 ms.
Other compiler work ran on separate cores, so treat these times as
exploratory. No Black formatting speed is implied.

## Compact alternatives and integer sets

One inline alternative plus a thin out-of-line list reduced both
`Choices<Kind>` and `Choices<Site>` from 24 to 16 bytes on LP64.
This returns `Fact` to 88 bytes with the extra numeric domain. Subset
replay does no allocation. The [Black graph check](black-compact.json)
compared 8 pairs on CPU 4, including the exact dump, diagnostics,
standard library and dependency tree. Both dumps matched. Median peak
RSS was 185,372 versus 184,902 KiB. Analysis time moved from 1,309
to 1,373 ms, with substantial run-to-run variation. Faster analysis
wall time is unproven.

Using the Black Callgrind procedure above with `--stdlib "$STDLIB"`,
one process per version pinned to CPUs 0 and 1 respectively, yielded
the following inclusive guest instruction counts. The same 875
diagnostics and transfer counts were observed. Rows overlap.

| Scope | Binary64 baseline | Compact |
| --- | ---: | ---: |
| Command | 16,682,922,261 | 16,656,220,174 |
| Solver | 6,187,509,323 | 6,160,273,104 |
| Fact join | 568,226,334 | 544,794,483 |
| Kind join | 58,649,937 | 41,571,656 |
| Site join | 28,192,196 | 18,868,854 |

For Go, repeat the binary64 experiment with those builds as
`--previous`, using 12 rounds on [CPU 4](go-packed) and 18
on [CPU 3](go-packed-cpu3) with `--skip-instructions` on the latter.
The table stores full signed keys, tracking membership of zero in the
header. All 60 candidate trials produced 3162. Process wall medians in ms.

| CPU | Policy | Prior | Packed | Codon | Wins vs prior | Wins vs Codon |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 4 | Python | 951.89 | 920.87 | 966.87 | 12/12 | 12/12 |
| 3 | Python | 1303.90 | 1284.69 | 1382.03 | 11/18 | 14/18 |
| 4 | wrap64 | 900.61 | 878.24 | 958.84 | 8/12 | 9/12 |
| 3 | wrap64 | 1251.98 | 1228.23 | 1352.20 | 13/18 | 16/18 |

The in-program wins against Codon matched the process counts, 26/30
for default and 25/30 for wrapping. Guest instructions fell from
4,285,620,244 to 4,074,808,147 and from 3,789,017,578 to 3,600,594,230
respectively. RSS probes were 2,176 and 2,048 KiB on each CPU.
Executable sizes stayed at 35,352 and 30,048 bytes. The CPU 4 trials
overlapped compiler profiles on separate cores. The CPU 3 repetition
used the same compiler, after the profiles finished. Compare only within
each interleaved experiment.

### N-body and exposed numerical costs

Place the unmodified Codon `bench/codon/nbody.py` at
`$APPS/nbody/python.py`. Its SHA-256 is
`e391030a30e25bdcbd8ba6b5e8532154c255cd69e722233009693f87f5e8006d`.
Use the tool versions and old native compiler from the first native
comparison above. For each size run the following on one CPU.

```sh
taskset -c 4 python3.14 -B benchmarks/integer_modes.py --apps "$APPS" \
    --case nbody --rounds 18 --nbody-steps "$STEPS" --compiler "$OLD" \
    --runtime "$RUNTIME" --clang "$CLANG" --codon "$CODON" --time "$TIMER" \
    --output "$BASE"
taskset -c 4 python3.14 -B benchmarks/rewrite/compare.py --base "$BASE" \
    --case nbody --rounds "$ROUNDS" --apps "$APPS" --compiler "$NEW" \
    --clang "$CLANG" --time "$TIMER" --output "$OUT"
```

Use 10,000 steps and 30 rounds for `nb-std` and `nb-ordered`, then
200,000 steps and 24 rounds for `nb-long` and `nb-ordered-long`.
Add `--skip-instructions` to the first command for the long run.
The candidate is the first working insertion-order implementation.
Both energy lines match CPython 3.14.5 exactly, including the final
−0.16901644126443113 and −0.16908371256964036 respectively. The
CPython process probes took 0.06 and 0.88 seconds. The last line of
the application reports execution time. Medians below are milliseconds,
with process and in-program times separated by a slash.

| Steps | Policy | Saved Imre | Candidate | Codon | Wins vs Codon |
| ---: | --- | ---: | ---: | ---: | ---: |
| 10,000 | Python | 4.796 / 2.582 | 4.817 / 3.190 | 9.324 / 2.972 | 30 / 9 |
| 10,000 | wrap64 | 4.623 / 2.506 | 4.637 / 3.096 | 9.222 / 2.829 | 30 / 5 |
| 200,000 | Python | 54.093 / 51.288 | 63.674 / 61.279 | 65.953 / 58.023 | 19 / 4 |
| 200,000 | wrap64 | 53.353 / 50.501 | 62.944 / 60.803 | 65.421 / 57.706 | 20 / 5 |

The startup advantage masks a loop regression. At 200,000 steps the
saved implementation won 24/24 execution pairs in Python mode and
23/24 in wrap64. At 10,000 steps guest instructions were 25,269,267
and 25,052,323. The saved compiler used 20,656,457 and 20,656,487.
The portable Codon profiling build used 36,522,949. Native Codon
supplied the timed results. Candidate binaries measured 26,128 and
25,536 bytes, with RSS probes of 1,280 and 1,152 KiB.

### Removing bounds with a stable shape

Repeat the above comparisons with the matching ordered candidate
directory as `--previous`. Results are `nb-bounds` (30 pairs) and
`nb-bounds-long` (24 pairs). The longer run used the earlier empty
iteration proof. After narrowing that proof the default application
executable was byte identical. No N-body code changed.

| Steps | Policy | Ordered loop ms | Bounds loop ms | Codon loop ms | Loop wins vs ordered / Codon | Process ms vs Codon |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 10,000 | Python | 3.443 | 3.186 | 3.215 | 25 / 16 | 5.216 vs 11.018 |
| 10,000 | wrap64 | 3.306 | 3.030 | 3.175 | 22 / 18 | 4.789 vs 10.970 |
| 200,000 | Python | 64.879 | 61.117 | 61.118 | 16 / 13 | 63.255 vs 69.576 |
| 200,000 | wrap64 | 66.403 | 60.392 | 61.840 | 23 / 15 | 62.678 vs 70.418 |

Long guest instruction counts fell from 487,918,336 to 426,115,079
and from 484,848,011 to 422,848,052. The process probes and binary
sizes were unchanged. The nearly tied long execution medians give
insufficient evidence for a general lead over Codon.

### Inline list payloads

Use `nb-long` with `nb-bounds-long` as the previous build and run 36
rounds for [nb-fixed-long](nb-fixed-long). The ten escaping triples
became ten 24-byte objects with no backing pointers. Whole-run
`GC_malloc` calls fell from 23 to 13, `GC_malloc_atomic` held at ten
and `GC_malloc_kind` fell from 36 to 26. The last count includes
allocator internals and should not be added to the other two.

| Mode | Guest instructions before and after | Execution ms before and after | Codon ms | Wins vs prior / Codon |
| --- | --- | --- | ---: | ---: |
| Python | 426,115,079 → 416,116,694 | 80.042 → 75.388 | 80.250 | 25 / 23 |
| wrap64 | 422,848,052 → 412,840,416 | 65.454 → 64.373 | 64.400 | 17 / 20 |

[Go](go-shape) on CPU 4 used 12 rounds against `go-packed`.
Both the stable index checks and the new list shapes are included.
Default guest instructions went from 4,074,808,147 to 4,010,892,581.
Wrapping went from 3,600,594,230 to 3,539,170,643. The corresponding
process medians went from 1,330.911 to 1,314.114 ms and from 1,191.921
to 1,250.010 ms. Codon measured 1,288.035 and 1,344.033 ms.
The candidate won 7/12 and 9/12 pairs against Codon, but only 3/12
wrapping pairs against the prior version. Compiler and differential
runs on other cores shared the host CPU quota. The instruction savings
alone do not establish a speedup.

### Exceptional floating powers

[nb-pow-long](nb-pow-long) uses 30 rounds against `nb-fixed-long` on
CPU 4. Moving argument classification to a cold function reduced guest
instructions to 396,716,638 (default) and 393,243,585 (wrap64).
The two binary sizes grew by 40 bytes. Execution medians were **slower**
than the direct predecessor, 78.943 vs 76.784 ms and 81.756 vs
77.585 ms. The change corrects a Python exception mismatch.

[nb-pow-confirm](nb-pow-confirm) repeats on CPU 4 with the original
`nb-ordered-long` as `--previous`, 48 rounds and `--skip-instructions`.
This measures the combined effects of the stable bounds, inline lists
and power change. Both experiments used `nb-long` as `--base`.
All energy lines matched the reference.

| Mode | Ordered loop ms | Combined loop ms | Codon loop ms | Wins vs ordered / Codon | Process wins vs Codon |
| --- | ---: | ---: | ---: | ---: | ---: |
| Python | 91.224 | 80.444 | 84.356 | 34 / 28 | 31 |
| wrap64 | 90.481 | 79.005 | 81.410 | 34 / 36 | 39 |

Other workloads ran on separate cores of the same quota during these
trials. Compare within each interleaved run. The small margin over
Codon needs independent repeats.

A [24-round Go repeat on CPU 0](go-shape-cpu0) used `go-packed` as
`--previous` and `--skip-instructions`. It includes the final guards
for empty storage. In default mode the process medians in milliseconds
were 2,598.896 prior, 2,670.894 candidate and 2,869.633 Codon.
In wrap64 the corresponding numbers were 1,697.066, 1,665.954 and
1,934.710. Execution and wall wins were identical, 14/24 and 13/24
against the predecessor, 16/24 and 21/24 against Codon. CPU 0 was
substantially slower during this trial. Do not pool its times with CPU 4.

### Class observations on unmodified Black

[Six interleaved pairs](black-class-graph.json) on CPU 4 with the edit
profile compare the synchronous exception build (the local precursor
of `12365fcff` before sparse context validation was moved to a separate
loop) with the class-observation build. Use `black_graph.py` as above
with `--rounds 6` and `--stdlib` pointing to the Python 3.14.5 source
library. The JSON includes executable and source fingerprints. Both
graphs failed to compile. The harness reported different facts and
diagnostics and exited 1 after writing all samples, as required by its
equivalence check.

| Median or graph count | Earlier | Class observations |
| --- | ---: | ---: |
| Live functions | 341 | 359 |
| Live blocks | 1,425 | 1,580 |
| Diagnostics | 1,016 | 931 |
| Frontend ms | 2,829.9 | 2,956.7 |
| Verification ms | 546.9 | 539.8 |
| Analysis ms | 2,286.1 | 2,365.3 |
| Process ms | 5,791.2 | 6,055.7 |
| Peak RSS KiB | 191,164 | 192,798 |

The new analysis does more work. The 4.6% increase in median process
time includes host contention from separate builds and tests on other
cores. This experiment establishes coverage and cost together. It
does not isolate the cost of an individual compiler pass or measure
formatter throughput.

### Lexical metadata on the Black graph

[Four alternating pairs](black-qualified.json), same entry and
dependencies, Linux CPU 4, Python 3.14.5, edit profile, standard library
enabled. Before is `44905aebf`, after uses Ruff and ty `6886333cd`.
The harness reports different facts and exits nonzero as expected. Both
compilers reject the incomplete graph. Separate builds and sanitizer
tests were running on other cores.

| Measure | Before | After |
|---|---:|---:|
| Live functions | 359 | 360 |
| Live blocks | 1,580 | 1,585 |
| Diagnostics | 931 | 917 |
| Frontend median ms | 2,615.8 | 2,653.6 |
| Verification median ms | 536.2 | 541.1 |
| Analysis median ms | 2,250.7 | 2,293.8 |
| Process median ms | 5,569.7 | 5,655.9 |
| Peak RSS median KiB | 192,644 | 192,928 |

Median process time rose 1.5% in this sample. The workload changed,
and the process observations overlap. No speed claim follows from this
comparison.

### Go after class and lexical metadata

[Raw samples and profiles](go-classes) for public `49441a8e1`. Repeat
`compare.py --case go --rounds 12` on Linux CPU 4 with `go-shape`
as the previous directory and the same saved `first-native` reference.
One candidate at a time, exact output checks, no competing compiler or
test jobs during timed samples. The clock times include machine noise.
The baseline and Codon were rerun in this experiment.

| Policy | Previous process ms | Process ms | Codon ms | Execution ms vs Codon | Process wins vs previous / Codon | Instructions | Peak KiB | Bytes |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Python | 900.388 | 906.637 | 970.692 | 904.621 vs 959.520 | 6 / 12 | 4,010,897,249 | 2,176 | 35,352 |
| wrap64 | 869.478 | 880.006 | 976.351 | 877.022 vs 962.561 | 5 / 12 | 3,539,171,691 | 2,048 | 30,048 |

Median time went up against the previous Imre binary. The instruction
differences were +4,668 and +1,048. Allocation calls stayed at 323,201
`GC_malloc`, 232,461 `GC_malloc_atomic` and 123,000 `GC_realloc` in
both policies. The executable sizes were unchanged. This is strong
evidence against a large new cost on this graph. Earlier measurements
under a shared quota include losses to Codon, and this run alone does
not establish superiority under every machine condition.

### Conditional namespaces on Black

[Four more pairs](black-namespace.json) use the same `black_graph.py`
probe, CPU 4, Python 3.14.5 standard library, normal edit profile.
The before compiler is `49441a8e1`. The after build uses `6b8fe8362`
from the Ruff fork. The script exits nonzero because diagnostics and
reachable facts change. Imre compilation and differential tests ran
on other CPUs sharing the same quota.

| Measure | Before | After |
|---|---:|---:|
| Live functions | 360 | 360 |
| Live blocks | 1,585 | 1,644 |
| Function definitions | 12,292 | 12,361 |
| Diagnostics | 917 | 925 |
| Distinct reports | 857 | 841 |
| Frontend median ms | 2,902.4 | 3,138.2 |
| Verification median ms | 573.1 | 651.4 |
| Analysis median ms | 2,183.3 | 2,635.6 |
| Process median ms | 5,858.5 | 6,690.5 |
| Peak RSS median KiB | 192,482 | 194,200 |

A fresh analysis of the changed program costs more in this sample.
The output still contains unresolved block parameters and missing
modules. The 22 unsupported class-body statements no longer appear.
Do not interpret fewer distinct diagnostics as verified functionality
of the formatter.

### SSA copies on Black and the application suite

Compare public `c219785c8` with the source parameter pass. Linux CPU 4,
alternating fresh processes, other verification work sharing the quota.
Use the preceding `black_graph.py` setup, the CPython source library,
and this revision's `black_entry.py`. First use both compilers with
their own edit profiles for eight rounds. Then rebuild the earlier
revision with
`--config 'profile.edit.package.imre-ir.opt-level=1'` and run six rounds.
The benchmark exits nonzero in both runs because the diagnostic and
fact hashes differ. The same CPython reference prints `x = 1`.

| Median | [Edit before](black-copies.json) | Edit after | [Controlled before](black-copies-controlled.json) | Controlled after |
|---|---:|---:|---:|---:|
| Frontend ms | 2,614.2 | 2,081.1 | 2,352.0 | 2,149.3 |
| Verify ms | 520.7 | 95.5 | 126.0 | 101.7 |
| Analysis ms | 2,046.2 | 1,932.4 | 2,140.8 | 1,984.2 |
| Process ms | 5,420.2 | 4,221.5 | 4,719.7 | 4,343.6 |
| Peak KiB | 192,826 | 192,374 | 194,638 | 192,526 |

The shared machine was variable. One controlled baseline analysis
alone took 5.62 seconds. The structural changes are more reliable.
Run `inspect` with the same entry, site and stdlib to see 746,164 →
587,457 values across 85,578 blocks. Both analyses reach 360 functions,
1,644 blocks and 1,962 calls. Block transfers fall from 3,247 to 3,106
and subscriptions from 37,860 to 35,253. Total issues fall from 925 to
891 while distinct reports rise from 841 to 845. Nine generic unresolved
parameter reports disappear. Thirteen reports refer more directly to
operations such as the missing `Path` binding and `stat` attribute.
Neither revision can compile Black.

[Application builds](copy-artifacts.json) record SHA-256 and byte counts.
Use each source from the integer and application suites, including
Codon's original `bench/codon/sum.py`. Repeat the following for both
compilers, both modes and all seven sources with the same Clang 18.

```sh
"$IMRE" build "$SOURCE" --no-cache --clang "$CLANG" --opt-level 3 \
  -C "int-overflow=$MODE" --emit-c "$OUT.c" --emit-llvm "$OUT.ll" -o "$OUT"
sha256sum "$SOURCE" "$OUT"
wc -c "$OUT" "$OUT.c" "$OUT.ll"
```

All fourteen executables matched their corresponding baseline byte for
byte. Default Go generated C fell from 138,101 to 125,879 bytes. The
executable stayed at 35,352 bytes. The reduction in intermediate code
gives no native speedup on these builds.

## Relational bounds

Use the previous `compare.py` recipe on CPU 4 with the original sources,
CPython 3.14.5 answers and Codon 0.20.9. Use the Fannkuch base (9),
long N-body base (200,000 steps) and first native Go base. For
`3b51d61b6` use [fann-copies](fann-copies) after `list-bounds` with
18 rounds and [nb-copies](nb-copies) after `nb-pow-confirm` with 24
rounds and `--skip-instructions`. Set `--previous` to those two
results and `go-classes` respectively for the runs below. All three
participants ran in balanced order. Compare only within rows, since
compiler builds and test jobs on other CPUs shared the machine quota.

| Input | Policy | Rounds | Process ms prior / new / Codon | New wins vs prior / Codon | Execution ms new / Codon | Execution wins vs Codon | New instructions |
|---|---|---:|---|---|---|---:|---:|
| [Fannkuch](fann-rel2) | Python | 24 | 75.29 / 74.48 / 75.28 | 13 / 18 | 72.41 / 67.79 | 2 | 348,223,443 |
| Fannkuch | wrap64 | 24 | 86.48 / 85.40 / 79.31 | 17 / 6 | 83.05 / 70.79 | 2 | 384,081,229 |
| [N-body](nb-rel2) | Python | 36 | 69.89 / 74.58 / 87.00 | 18 / 27 | 71.67 / 74.24 | 21 | 396,716,890 |
| N-body | wrap64 | 36 | 67.47 / 65.31 / 79.88 | 22 / 28 | 61.84 / 70.05 | 26 | 393,243,475 |
| [Go](go-rel2) | Python | 12 | 984.62 / 981.84 / 1076.34 | 6 / 12 | 977.24 / 1057.38 | 12 | 4,010,892,098 |
| Go | wrap64 | 12 | 1007.17 / 1043.22 / 1144.77 | 3 / 11 | 1040.60 / 1131.52 | 10 | 3,539,175,965 |

The Go executable hashes match their respective prior builds. The 3.6%
increase in wrap64 median process time measures noise for identical code.
Both policies recorded 323,201 GC_malloc, 232,461 GC_malloc_atomic and
123,000 GC_realloc entries. Default N-body's median process time
increased with a split of 18 to 18. Both energy lines still matched.

Fannkuch started at 430,231,615 and 473,349,676 instructions. Removing
checks cut about 19% in each case. Codon still won the loop in 22 of 24
rounds for both policies. Inspect the [prior](fann-copies-map) and
[current](fann-checked-map) instruction maps. Use the source map
procedure in [PROFILING.md](../PROFILING.md) with `--line-tables`,
`--function main --physical-pcs`, input 9, and no function symbol
manifest because of inlining. Verify the executable text against the
ordinary build. Totals for these separate traces include startup noise.
In the new default build the comparison at line 16 runs 13,063,680
times. The taken update executes 6,531,840 times. This suggests a
branch cost, even when the access is already proved safe.

## Same-address word stores

Repeat the Fannkuch measurement above using `fann-rel2` as `--previous`.
The [first batch](fann-pred1) includes Callgrind and timed samples. Use
`--skip-instructions` for [CPU 3](fann-pred-cpu3) and for the final
[CPU 4 run](fann-pred-quiet) with compiler and test jobs idle. All three
runs have byte-identical candidate executables per policy. The first
two used an earlier compiler before recognizing equal constant keys
and adding the plan dump. Both overlapped other jobs on this machine.
All outputs matched CPython's `Pfannkuchen(9) = 30`.

| CPU | Policy | Rounds | Process ms prior / new / Codon | Process wins vs prior / Codon | Execution ms prior / new / Codon | Execution wins vs prior / Codon |
|---|---|---:|---|---|---|---|
| 4 | Python | 36 | 123.83 / 72.56 / 132.91 | 34 / 35 | 120.60 / 68.70 / 113.08 | 35 / 34 |
| 4 | wrap64 | 36 | 111.50 / 68.23 / 111.06 | 35 / 31 | 109.17 / 65.09 / 92.08 | 35 / 29 |
| 3 | Python | 48 | 190.49 / 115.72 / 196.76 | 47 / 47 | 184.94 / 108.09 / 168.75 | 47 / 47 |
| 3 | wrap64 | 48 | 214.00 / 132.13 / 201.37 | 45 / 46 | 208.09 / 125.93 / 177.50 | 46 / 44 |
| 4 quiet | Python | 48 | 82.20 / 48.25 / 82.57 | 48 / 46 | 79.38 / 45.87 / 72.79 | 48 / 46 |
| 4 quiet | wrap64 | 48 | 85.93 / 53.25 / 80.86 | 48 / 48 | 83.81 / 51.01 / 72.13 | 48 / 48 |

Default instructions went up from 348,223,443 to 368,178,887. The
wrap64 count rose from 384,081,229 to 404,036,700. The binary sizes
were 26,072 and 16,912 bytes respectively. The [mapped profiles](fann-pred-map)
use the same separate trace procedure. A value selection removes a
branch at the price of executing the small update on both paths.
This evidence covers input 9 on this host. It does not establish a
benefit for all branches or hardware.

## Synchronous generator frames

[Six alternating development-profile pairs](black-generators.json)
compare `ea228aa01` with the new ty pin and native suspension work.
Use the same `black_graph.py` invocation, CPython 3.14.5 library, Black
26.12.0 source environment and affinity to CPU 4 as above. Rust checking
and native tests were running on other cores. These are engineering
measurements, not evidence of faster formatting.

| Median | Before | With frames |
| --- | ---: | ---: |
| Frontend | 2.397 s | 2.476 s |
| Verify | 108 ms | 111 ms |
| Analyze | 2.355 s | 2.180 s |
| Wall | 5.148 s | 4.880 s |
| Peak RSS | 192008 KiB | 193582 KiB |

The probe intentionally exits nonzero for differing facts or diagnostics.
Reachable functions remain 360, blocks rise from 1644 to 1656 and
unresolved sites fall from 891 to 889 (845 to 843 distinct diagnostics).
Comparing sorted diagnostics after normalizing generated IDs shows four
removed unsupported yield diagnostics in `types.py` and
`_collections_abc.py` and two new unresolved calls for asynchronous
generators. Their unsupported async entry diagnostics remain.
The CPython formatting reference succeeds. Imre stops during analysis.

The Clang 18 O3 no-cache matrix for Go, primes, float, n-body, spectral
norm, Fannkuch and sum produced byte-identical executables for all 14
comparisons, seven for each integer policy. Changing the pinned dependency
required a 210 s edit build with two build jobs on this host. The following
test build took 25 s and checking the new dependency for Clippy took 52 s.
Those costs include recompiling fork dependencies. A source edit within
the same dependency revision reuses them.

## Delegating generators

[Four interleaved pairs](black-delegation.json) compare `fa42976f7`
with delegation on the same entry, site, stdlib and CPU. During this
run other cores handled sanitizer tests. The probe flags different
dumps and diagnostics. After normalizing generated IDs, sorted
diagnostics agree exactly (889 sites). One additional definition
is indexed. Reachability remains 360 functions, 1656 blocks, 1962
calls and 11546 slots. Existing module initialization failures still
prevent reaching the formatter.

| Median | Ordinary yields | Including delegation |
| --- | ---: | ---: |
| Frontend | 2.308 s | 2.201 s |
| Verify | 116 ms | 103 ms |
| Analyze | 2.021 s | 2.078 s |
| Wall | 4.492 s | 4.531 s |
| Peak RSS | 191552 KiB | 194110 KiB |

The seven-application matrix described above produced 14 identical
executables again. These programs do not stress delegation. The native
tests exercise it with nested, recursive and partially exhausted
generators, list mutation, shared iterators and exceptional exits.

## Repeated native compilation

[Raw build triples](reuse-v2.json) compare the same driver with caching
disabled, an object miss, and a hit. The program selection includes
class bodies, loops, generators, nested delegation, containers and
floating-point arithmetic. Use CPU 4, Clang 18.1.8 and CPython 3.14.5.

```sh
cargo build --profile edit --locked -p imre-compiler
taskset -c 4 python3.14 -B benchmarks/rewrite/native_reuse.py \
    --compiler target/edit/imre --clang clang --rounds 2 --output reuse.json
```

Each round starts with an empty private directory. The first miss
includes the one-time compiler and dependency digest. Each program
is built at O0 and O3 with UBSan and both integer policies. Direct
builds alternate before and after the miss and hit. Each measurement
uses a separate input and output directory. The script requires a
matching executable digest for each triple and records microseconds.
Other cores ran differential tests. These are development build times,
not application runtimes.

| Median process ms | Direct | Miss | Hit | Faster hits |
| --- | ---: | ---: | ---: | ---: |
| O0 | 197.20 | 381.85 | 173.02 | 33/40 |
| O3 | 285.31 | 446.30 | 166.53 | 39/40 |
| All | 238.01 | 414.75 | 172.30 | 72/80 |

All 80 triples matched. Misses are expensive because dependency
probes run again before publication. Fresh linking remains a floor
on tiny build times. Keep the cache opt-in and measure uncached
performance separately.

A new test build of the five store tests inside the compiler binary
took 158 s with a different dev-dependency feature set, including a
rebuild of Ruff and ty. Moving the native driver into its own crate
took 10.92 s for the first isolated test build. Reusing its staging
directory helper removed the test-only filesystem dependency.
The resulting isolated test run took 1.72 s with SHA-256 already built.
These are observed local development timings with different initial
artifacts, not controlled cold-build ratios.

## Lazy maps and binary trees

Use the first comparison's trusted Codon checkout at `e0cf82cc`,
CPython 3.14.5, Codon 0.20.9, Clang 18, Callgrind 3.24 and the saved
Imre compiler and archive. Staging from this checkout reproduced both
source digests. Imre and CPython use the original serial Python program.
Codon uses its upstream port with typed recursive fields. Validate every
checksum and the positive timing line before accepting a sample.

```sh
taskset -c 4 python3.14 -B benchmarks/integer_modes.py --checkout "$CODON_SRC" \
    --case binary_trees --tree-depth 10 --rounds 18 --compiler "$OLD" \
    --runtime "$RT" --clang "$CLANG" --codon "$CODON" --time "$TIMER" \
    --output "$BASE"
taskset -c 4 python3.14 -B benchmarks/rewrite/compare.py --base "$BASE" \
    --apps "$BASE/sources" --case binary_trees --rounds 30 --compiler "$NEW" \
    --clang "$CLANG" --time "$TIMER" --output "$OUT"
```

The [reference run](baseline-trees/binary_trees/summary.json) records
CPython at 50 ms process time and 7,552 KiB peak in one GNU time sample.
The paired measurements below alternate the three executables on CPU 4.
Other CPUs ran selective verification. Each cell with three times reports
the median for old Imre, the rewrite and Codon in that order. Wins count
the rewrite against old Imre and Codon respectively.

| Policy | Wall ms | Wall wins / 30 | Program ms | Program wins / 30 | Rewrite instructions |
| --- | --- | --- | --- | --- | ---: |
| [Python](trees-map/binary_trees/python) | 3.51 / 6.82 / 12.71 | 0 / 29 | 1.28 / 3.57 / 4.37 | 0 / 24 | 31,070,814 |
| [wrap64](trees-map/binary_trees/wrap64) | 15.04 / 6.05 / 12.10 | 30 / 30 | 12.75 / 3.21 / 4.09 | 30 / 30 | 28,487,316 |

The rewrite's binaries were 32,064 and 22,520 bytes. Each recorded 2,688
KiB peak. Codon used 116,824 bytes and 7,872 KiB. Binary sizes exclude
shared libraries. Its portable build took 38,238,955 instructions.
Old Imre used 10,583,238 and 134,942,036 instructions. This is a real
regression against the old default. The rewrite's two policies still call
`GC_malloc` 135,877 and 135,873 times respectively. The nested
`GC_malloc_kind` counts overlap and must not be added. Recursive allocation
and traversal need independent investigation.

### Sharing a solve on Black

[Four alternating pairs](black-map-share.json) use `black_graph.py` with
the real Black site and CPython library on CPU 4. The intermediate builds
differ in the scheduling of function splitting relative to implicit call
expansion. The separate schedule solves after expansion before considering
any split. To reproduce the comparison on the integrated compiler, require
`edits.is_empty()` in the split condition of `specialize.rs` for the control
build. Use the same edit profile for both builds and `--rounds 4`.
The recorded experiment preceded selective StopIteration effects.
All four pairs had identical diagnostic and full analysis dump hashes.
Median analysis time changed from 2.760 to 2.072 s, median wall time from
5.289 to 4.528 s and median peak RSS from 198,526 to 194,854 KiB.
Both schedules still report 889 issues. This measures compilation only.

### Readiness through specialization

Repeat the binary trees depth 10 comparison with `--rounds 36` and
`--previous` pointing at the first rewrite results above. Use a fresh
output directory. The same CPU and toolchain were used. Each row gives
the prior and current rewrite and Codon program medians, followed by wins
against the prior rewrite and Codon, and candidate instruction count.

| Policy | Program ms | Wins / 36 | Instructions |
| --- | --- | --- | ---: |
| [Python](trees-presence/binary_trees/python) | 3.934 / 3.446 / 4.414 | 27 / 32 | 29,101,357 |
| [wrap64](trees-presence/binary_trees/wrap64) | 3.339 / 3.340 / 4.755 | 18 / 33 | 26,386,771 |

Removing two field flags makes the node two pointers on this LP64 target.
All 19 generated field and global readiness tests or flag stores counted
by `rg -c '(->has_f|if \(!has_g)'` on the previous Python-mode C source
disappeared. Allocation counts are unchanged. Instruction counts fell
by 6.3% and 7.4%. The wrapping times offer no evidence of a speedup.
All 14 previously measured non-tree application executables were
byte-identical to the preceding rewrite.

### Caller-owned records

Use the [tree commands](#lazy-maps-and-binary-trees) with the same inputs.
Each row gives median program times in ms for this rewrite, the comparator
and host-targeted Codon. Wins are paired against the comparator and Codon.
Every timed and instrumented program produced all the CPython checksums.

| Depth | Policy | Rounds | Comparator | Program ms | Wins |
| ---: | --- | ---: | --- | --- | --- |
| 10 | [Python](trees-region/binary_trees/python) | 42 | 99cdf7fb6 | 2.360 / 8.882 / 12.421 | 40 / 40 |
| 10 | [wrap64](trees-region/binary_trees/wrap64) | 42 | 99cdf7fb6 | 4.207 / 19.336 / 24.394 | 41 / 42 |
| 10 | [Python repeat](trees-region-repeat/binary_trees/python) | 48 | 99cdf7fb6 | 1.073 / 3.835 / 5.311 | 47 / 48 |
| 10 | [wrap64 repeat](trees-region-repeat/binary_trees/wrap64) | 48 | 99cdf7fb6 | 0.870 / 3.680 / 6.006 | 48 / 48 |
| 15 | [Python](trees-region-long/binary_trees/python) | 24 | saved Imre | 83.568 / 46.104 / 324.265 | 0 / 24 |
| 15 | [wrap64](trees-region-long/binary_trees/wrap64) | 24 | saved Imre | 75.462 / 918.499 / 346.996 | 24 / 24 |

Depth 10 uses CPU 4 and `compare.py --previous` with the readiness
checkpoint. The repeat adds `--skip-instructions`. Load varied sharply
during the first measurement. Both runs use byte-identical executables.
Do not infer policy speedups by dividing times across rows. For depth
15 use CPU 1, [a new baseline](trees-depth15-base) from
`integer_modes.py --tree-depth 15 --rounds 12 --skip-instructions`
and `compare.py --rounds 24 --skip-instructions` with no previous
override. All three runs use the same candidate and Codon binaries.
The depth-15 RSS samples were 4,480 and 4,224 KiB for the rewrite,
8,300 and 8,096 KiB for the saved compiler and 15,440 KiB for Codon.

At depth 10 Callgrind counts 10,905,139 and 8,043,839 instructions
(62.5% and 69.5% lower than the preceding rewrite). The named
`GC_malloc` counts fall to 23 and 19. The profiler also counts malloc,
calloc, realloc and free. Both policies show 541 malloc and 541 free
calls including process overhead. Counts at different layers overlap.
The executables occupy 31,944 and 22,448 bytes excluding libraries.

The old default still wins decisively at depth 15. Inspect its
`default.ll` at the call to `fn_2`. A projection of the input tuple
keys a previous successful result. Most invocations skip both the
builder and recursive visitor. The new placement changes the cost of
allocating a tree but still constructs and traverses every tree.

### Reusing results of private computations

Repeat the [caller-owned records](#caller-owned-records) procedure.
The depth-10 comparison uses `--previous` with the output from
`185aeaac5`. For depth 15 run against the same [saved compiler
baseline](trees-depth15-base). The program prints the same checksums
as CPython on every measured execution. The compiler derives which
parts of the actual arguments the call observes. A successful result
may be reused when those parts match, even if the rest of a tuple
changes. [Eligibility and lifetime](../../docs/rewrite/native.md#successful-scalar-calls).

Each row reports median program milliseconds for the rewrite, comparator
and host Codon, then paired wins against the comparator and Codon.
Use the linked JSON for process time, compiler stages, hashes and raw
samples. The long first run overlapped other compilation and testing.

| Depth | Policy | Rounds | Comparator | Program ms | Wins |
| ---: | --- | ---: | --- | --- | --- |
| 10 | [Python](trees-keys/binary_trees/python) | 42 | 185aeaac5 | 0.287 / 2.298 / 10.657 | 42 / 42 |
| 10 | [wrap64](trees-keys/binary_trees/wrap64) | 42 | 185aeaac5 | 0.215 / 1.049 / 7.849 | 38 / 42 |
| 15 | [Python](trees-keys-long/binary_trees/python) | 24 | saved Imre | 60.440 / 223.900 / 1519.770 | 24 / 24 |
| 15 | [wrap64](trees-keys-long/binary_trees/wrap64) | 24 | saved Imre | 47.406 / 4689.315 / 1489.667 | 24 / 24 |
| 15 | [Python repeat](trees-keys-repeat/binary_trees/python) | 24 | saved Imre | 19.713 / 72.492 / 466.266 | 24 / 24 |
| 15 | [wrap64 repeat](trees-keys-repeat/binary_trees/wrap64) | 24 | saved Imre | 14.294 / 1289.329 / 394.314 | 24 / 24 |

The repeat ran after native testing finished, with the compiler build
paused. All three measurements have identical executable hashes within
each policy, including after correcting the cache-hit conversion for
boolean results. The repeat's peak RSS samples were 4,480 and 4,224
KiB. Absolute times are host-sensitive. Compare competitors in the
same row, with default and relaxed semantics reported separately.

At depth 10, Callgrind records 3,434,650 and 2,956,830 instructions,
down from 10,905,139 and 8,043,839. Saved Imre used 10,583,238 and
134,942,036 instructions. The portable Codon comparison used 38,238,955.
The named malloc and free counts both fall from 541 to 40 per process.
The named GC_malloc counts (23 and 19) and executable sizes (31,944 and
22,448 bytes without libraries) are unchanged. The speedup here comes
from avoiding whole eligible calls. The compiler still constructs and
traverses trees on a miss. Workloads with no repeated keys can pay the
extra key comparisons without gaining a hit.

### Property access on the Black dependency graph

The [diagnostic inventory](black-properties.json) compares the compiler
at `4dd4db9ca` with the property and global-binding revision. Both use
the same Black 26.12.0 source installation and CPython 3.14.5 library.
The reference executes the unmodified formatter in safe mode. Imre
still stops in analysis. This report measures coverage, not formatting
time.

```sh
python3.14 -IB benchmarks/rewrite/black_graph.py \
  --before "$BEFORE" --after "$AFTER" --site "$BLACK_SITE" \
  --stdlib "$(python3.14 -IB -c 'import sysconfig; print(sysconfig.get_path("stdlib"))')" \
  --time /usr/bin/time --inventory --output black-properties.json
```

| Observation | Before | After |
|---|---:|---:|
| Functions reached | 367 | 406 |
| Blocks reached | 1,682 | 1,896 |
| Calls | 1,983 | 2,038 |
| Issues | 903 | 990 |
| Distinct diagnostic lines | 853 | 937 |
| Unresolved global `property` | 23 | 0 |

Forty-five distinct messages disappeared and 129 appeared. Three
messages had a different multiplicity. Each count includes the complete
diagnostic text and source location after substituting the input roots.
Internal IDs in a diagnostic can change between builds. An issue
disappearing is not by itself proof of a fix. Check the newly reached
functions and differential tests. In particular the new graph exposes
37 unresolved property accessors, including uses of
`abc.abstractmethod` in `typing`, Click and platformdirs.

For timed compiler comparisons omit `--inventory`. The default path
still checks stable summaries, complete fact dumps, diagnostic digests
and input fingerprints, and fails on nonequivalent builds. An inventory
performs one probe per compiler and records differences explicitly.

### Exact return values on the Black graph

Repeat the property inventory above with `34a3a4032` as the before
compiler and the revision adding [black-returned.json](black-returned.json)
as the after compiler. Keep the same inputs, affinity and `--inventory`.
The input digests and the complete diagnostic difference are in that file.
The command runs unmodified Black on CPython and performs Imre analysis.
It does not measure native formatting.

| Observation | Before | After |
|---|---:|---:|
| Reached functions, including versions | 406 | 400 |
| Total functions, including versions | 12,374 | 12,368 |
| Calls | 2,038 | 2,038 |
| Abstract slots | 13,846 | 13,960 |
| Issues | 990 | 953 |
| Distinct diagnostic lines | 937 | 900 |
| Unresolved property accessors | 37 | 0 |

Exactly 37 distinct errors disappeared. None appeared or changed
multiplicity. The optimizer needs six fewer function versions. More
property slots receive concrete values. A separate 31-getter example
with a decorator that sets a function attribute resolves all 31 getters
but still needs writable function storage to generate an executable.

### Observed function fields

Repeat the graph inventory with `9bd704e7b` and the revision adding
[black-function-fields.json](black-function-fields.json). An intermediate
compiler with just the new Ruff dependency produced the same 953 issues
as the earlier revision. The saved before compiler uses this pin so the
inventory isolates the Imre changes.

| Observation | Before | After |
|---|---:|---:|
| Reached functions | 400 | 400 |
| Calls | 2,038 | 2,038 |
| Slots | 13,960 | 14,169 |
| Issues | 953 | 930 |
| Distinct diagnostic lines | 900 | 877 |

The removed diagnostics cover 15 `__doc__` lookups, four
`__isabstractmethod__` lookups, two `__click_params__` lookups and two
`close` lookups. None appeared or changed multiplicity. Some function
keys can legitimately be absent. A resolved lookup may therefore raise
an exception. This inventory measures analysis alone.

### Calls with a widened input

Run the same graph inventory with `--inventory --values` on
`e86a3f70c` and the revision adding
[black-integration.json](black-integration.json). This adds one dump per
build and counts values over reachable blocks, including their parameters.
The key for a value is the declaration ID, clone ordinal within that
declaration, function name, SSA value number and operation. Digests are
comparable when edits preserve these identifiers. Changes to the input
or frontend numbering can invalidate that comparison.

| Observation | Before | After |
|---|---:|---:|
| Reached functions | 400 | 392 |
| Calls | 2,038 | 1,933 |
| Function guards | 0 | 105 |
| Reached blocks | 1,890 | 2,092 |
| Live value rows | 45,606 | 46,091 |
| Unbounded kinds | 3,285 | 3,282 |
| Values still at bottom | 2,749 | 2,749 |
| Issues | 930 | 954 |
| Distinct diagnostic lines | 877 | 901 |

All 105 guards test the lexical definition of `abc.abstractmethod`.
The generic helper and its seven versions fall out of the live set.
The solver reports the first unresolved row per reachable block. Splitting
blocks exposed 24 more messages with identical bottom keys. No diagnostic
disappeared or changed multiplicity. The additional graph rows are a cost
of retaining the fallback. The inventory does not measure formatter speed.

### Attribute lookup on the Black import graph

Compare `c16c0c96b` with `22663786a`, the compiler adding
[black-attributes.json](black-attributes.json) using `--inventory --values`.
This is still an analysis of unmodified source. Compiling and running the
formatter remain open.

| Observation | Before | After |
|---|---:|---:|
| Reached functions | 392 | 392 |
| Calls | 1,933 | 1,933 |
| Reached blocks | 2,092 | 2,355 |
| Slots | 14,267 | 14,341 |
| Values at bottom | 2,749 | 2,775 |
| Unbounded kinds | 3,282 | 3,302 |
| Issues | 954 | 977 |
| Distinct diagnostic lines | 901 | 924 |

One diagnostic disappeared and 24 appeared. The new explicit lookup and
handler paths include real unresolved operations, particularly probes
for platform names like `os.sendfile`, `os.O_DIRECTORY` and
`os.register_at_fork`. Looking through CPython's Python-written
`os.py` reaches a wildcard import from the platform module. A missing
binding in an incomplete compiler model cannot establish absence.

### Wildcard bindings on the Black import graph

[Inventory](black-wildcards.json) with `black_graph.py --inventory --values`
and the same sources as above. Compare `e43b528ea` with only the Cargo
pin updated to `sharifhsn/ruff@863f51125` against the compiler adding this
report. This holds ty constant and isolates the consumer changes.

| Observation | Before | After |
|---|---:|---:|
| Reached functions | 392 | 681 |
| Calls | 1,933 | 3,054 |
| Reached blocks | 2,355 | 4,867 |
| Slots | 14,341 | 20,151 |
| SSA rows in reached blocks | 46,533 | 73,103 |
| Values at bottom | 2,775 | 3,930 |
| Unbounded kinds | 3,302 | 5,518 |
| Issues | 977 | 1,673 |
| Distinct diagnostic lines | 924 | 1,532 |

60 distinct messages disappeared, 668 appeared and five changed count.
Of the new ones, 64 are in `re/_parser.py`, 64 in `traceback.py`, 58 in
`argparse.py` and 20 in Black's `blib2to3/pgen2/pgen.py`. These are
conservative dependencies. Reachability does not prove that CPython runs
a particular path. Missing native modules such as `_ast` and `posix` and
unproven export declarations still block native execution. There is no
formatting time to report yet.

### Bounded literal choices in module guards

[Same inventory](black-literal-choices.json) on `4f9092211` and the
compiler adding this report. The `--inventory --values` mode records
normalized diagnostics and counts of reached SSA values. Definition
numbers change in this comparison, so compare aggregate counts rather
than treating the value hashes as stable identities.

| Observation | Before | After |
|---|---:|---:|
| Reached functions | 681 | 401 |
| Calls | 3,054 | 2,033 |
| Reached blocks | 4,867 | 2,628 |
| Slots | 20,151 | 14,660 |
| SSA rows in reached blocks | 73,103 | 49,356 |
| Values at bottom | 3,930 | 2,802 |
| Unbounded kinds | 5,518 | 3,238 |
| Issues | 1,673 | 1,016 |
| Distinct diagnostic lines | 1,532 | 966 |

566 distinct diagnostics disappeared, five changed multiplicity and
none appeared. The preceding revision conservatively preserved the
builtin fallback for globals subject to possible reflective deletion.
For an imported module both its normal name and the fallback
`builtins` differ from `__main__`. Losing both literals at that join had
made the CLI of the imported library reachable. Some new paths from
wildcard import support remain reachable. This reduction in analysis
scope does not establish Black execution or runtime performance.

An independent reproducer with the full CPython 3.14.5 standard library
and no site packages reduced reachable functions from 203 to two and
diagnostics from 562 to six before implementing the native module.
Save the following as `probe.py` and use `imre analyze probe.py --stdlib
"$stdlib" --dump` with each revision.

```python
import ast
print(ast.AST.__name__)
print(ast.Assign.__module__)
print(ast.Module._fields)
print(ast.AST._attributes)
print(ast.PyCF_ONLY_AST)
print(issubclass(ast.Assign,ast.stmt))
```

## Stable native ordering and partition generation

The [initial run](partition-order/set_partition/summary.json) uses the
same set_partition.py from Codon e0cf82cc6 in all modes. On input 12
CPython 3.14.5 produced 220958 in 0.36 s. Across [12 interleaved
rounds](partition-order/set_partition/samples.json), default Imre,
wrap64 and native Codon respectively took 88.28, 72.68 and 72.16 ms
end to end and 84.95, 69.42 and 62.31 ms inside the application.
Neither Imre policy established a win. Callgrind counted 545.56M,
493.92M and 393.78M instructions (portable Codon for attribution).
Both Imre binaries entered GC_malloc_kind 2,569,227 times, including
atomic allocations, versus 1,466,065 for portable Codon. No inferences
about production input 15 follow from this smaller case.

```sh
mkdir -p "$tmp/apps/set_partition"
cp "$checkout/bench/codon/set_partition.py" "$tmp/apps/set_partition/python.py"
taskset -c "$CPU" python3.14 -B benchmarks/integer_modes.py \
  --compiler "$IMRE" --clang "$CLANG" --codon "$CODON" --time "$TIME" \
  --apps "$tmp/apps" --output "$tmp/partition" --case set_partition --rounds 12
```

### Runtime-sized list storage

At the same input, [default](partition-storage/set_partition/python/summary.json)
won 11 of 12 process comparisons with Codon and [wrap64](partition-storage/set_partition/wrap64/summary.json)
won 12. Median process times were 62.27 vs 88.10 ms and 47.83 vs
78.21 ms respectively. The previous compiler, fd7165e87, was remeasured
in each round (106.85 and 81.65 ms). Imre beat it in all 24 pairs.
Callgrind counted 315.62M and 272.25M instructions. Both policies now
made 805,606 GC allocations. Sorting and the source text are unchanged.
Recreate the baseline above at fd7165e87. Then run the new compiler
with those same binaries and sources.

```sh
taskset -c "$CPU" python3.14 -B benchmarks/rewrite/compare.py \
  --compiler "$IMRE" --clang "$CLANG" --time "$TIME" --base "$tmp/partition" \
  --apps "$tmp/apps" --output "$tmp/placement" --case set_partition --rounds 12
```

For [a separate widening experiment](partition-indices/set_partition/python/summary.json)
repeat that command with `--mode python --previous "$tmp/placement"`
and a new output directory. A growing list can reach sys.maxsize but
its greatest valid index stays one below that limit. The solver now
retains this last finite step at recursive storage joins. Default code
uses native addition for the enumeration counter and the successor
slice boundary. Instructions fell from 315.62M to 306.93M. Candidate
process wins were 7/12 against placement alone, insufficient to isolate a
runtime improvement. Allowing the extra widening step adds at most one
threshold per endpoint. Overflow beyond signed bounds still opens it.

### Full set partition

At c7ca999fe, use the original Python source and the `integer_modes.py`
command above with `--partition-size 15 --rounds 6 --skip-instructions`
and a fresh output path. The option was added in this measurement
commit. Use that harness with the c7ca999fe compiler. This is the
Codon e0cf82cc6 suite's full input. The source digest, policy-specific
binaries, hardware affinity and compiler digests are in the
[summary](partition-15/set_partition/summary.json) and
[tools](partition-15/tools.json). All native outputs matched CPython's
58443593 byte for byte, excluding each program's self-reported timer.

| Engine | Process s | Timed section s | Peak KiB | Bytes excluding shared libraries |
|---|---:|---:|---:|---:|
| CPython 3.14.5 | 112.14 | — | 7,040 | — |
| Default Imre | 14.650 | 14.641 | 2,432 | 31,208 |
| wrap64 Imre | 12.446 | 12.438 | 2,432 | 26,288 |
| Codon 0.20.9 | 21.276 | 21.249 | 7,984 | 121,464 |

Timings are medians over [all six orders](partition-15/set_partition/samples.json)
after one warmup cycle. Both Imre policies won all six pairs. Median paired
process ratios to Codon were 0.639 and 0.562. CPython and RSS came from
separate single runs. Timing used CPU 4. Frontend development continued
on other logical CPUs sharing this host. The instruction and allocation
profiles above apply only to input 12.

### Comparing a magnitude

The [small input](magnitude) uses the serial Mandelbrot source at
Codon `e0cf82cc6`, with N changed from 4096 to 64 and its original
timer. Use `integer_modes.py --case mandelbrot --apps DIR --rounds 6`
on a single CPU with `DIR/mandelbrot/python.py` staged as above.
The comparison driver then checks the hashes before alternating three
binaries on the same CPU. These are development snapshots before and
after predicate fusion, preceding the narrower numeric bounds. See
the manifests for exact compiler, source, Clang and executable hashes.
An independent CPython reference ran on another core.

Default mode fell from 143.86M instructions (58.18M in hypot) to 49.91M.
Median inner times were 17.45 and 9.56 ms, versus Codon 15.08 ms.
Wrap64 fell from 143.54M to 50.74M instructions, with times of 19.10
and 10.76 ms versus Codon 16.11 ms. All produced 292705. Use the
production size for the standings.

A sole comparison of a complex magnitude to an exactly convertible
scalar can reuse squared components. The common path compares with a
guard band of 32 binary64 epsilons. Each normal product, the sum and
the normal squared threshold contribute at most one rounding each.
A subnormal component product at the smallest admitted threshold is
below 2^-120 of that squared scale. Near equality, nonfinite sums,
extreme thresholds and overflow retain the original hypot operation
and exception. Shared results, local handlers and intervening effects
block the rewrite. The same exact-conversion proof permits one rounded
division when both integer inputs fit 53 bits. After widening, the
solver recovers tighter machine-word bounds from every incoming edge.

The [compact](magnitude/compact) and [dense](magnitude/dense) directories
chain the next two comparisons with `--previous`. They show 49.54M
then 42.22M default instructions and 50.70M then 43.34M in wrap64.
Timings varied considerably between batches. [Single full-size
checks](magnitude/full-dev.json) on CPU 4 with concurrent work on
other cores matched 1189854432. Peak KiB went from 526,464 to 33,920
to 17,664. Use these for attribution only. The last step reserves once
and skips the final identity product for squares with two finite,
nonzero components. Zero and exceptional results keep the original path.

## Buffered input and word counting

The unmodified [source](https://github.com/exaloop/codon/blob/e0cf82cc/bench/codon/word_count.py)
counts 136,001 distinct tokens in the pinned 16,777,211-byte input.
For a fresh output path and the same tool setup as above, use

```sh
python3.14 benchmarks/codon_native/word_corpus.py --codon-checkout "$CHECKOUT" \
  --ruff-checkout "$RUFF" --output "$WORDS"
taskset -c 1 python3.14 -B benchmarks/integer_modes.py --checkout "$CHECKOUT" \
  --compiler "$IMRE" --clang "$CLANG" --codon "$CODON" --output "$OUT" \
  --case word_count --word-source "$WORDS" --rounds 6 --skip-instructions
```

Use a Ruff checkout containing c91f079db. For [Callgrind](words/profile),
replace `--skip-instructions` with `--quick-words` and change the output.
This uses Codon's 64 KiB complete-line prefix, 1,849 lines. The [baseline](words/baseline)
uses the first stream build before the native error metadata change. Its
default, wrap64 and Codon median process times were 940, 966 and 961 ms.
Internal times were 926, 956 and 940 ms. The small differences are
inconclusive. The prefix profiles counted 3,709 GC_malloc and 533
GC_realloc calls in either Imre policy. Separate corpus runs from TAQ
as words and from the program that computes statistics.

### Private iterable results

Use `benchmarks/rewrite/compare.py` with `--case word_count --rounds 6`,
`--base "$OUT" --apps "$OUT/sources"` and a new output directory for each
of the two runs above. Include `--skip-instructions` only for the full
run. The driver checks the input digest as well as each executable.

The [prefix](words/pull-quick) shows GC_malloc calls dropping from 3,709
to 11 and GC_realloc from 533 to 3. Default instructions went from
8.97M to 8.00M and wrap64 from 8.75M to 7.89M. The [full run](words/pull-full)
compares each policy with its saved baseline and Codon on CPU 1.
Default median process times in ms were 1,061 / 1,193 / 1,159.
The corresponding wrap64 times were 1,384 / 2,364 / 2,310. Candidate
wins against Codon were 5/6 and 6/6, against the respective baselines
3/6 and 6/6. Host speeds varied substantially even within one batch.
These are provisional timing advantages, especially for default mode.
The two policy batches cannot establish a relative policy speedup.

## Original Mandelbrot at 4096

[Six rounds](mandelbrot-4096/mandelbrot) on CPU 4 used the original
`bench/codon/mandelbrot.py` at e0cf82cc6 without refresh.py's edits.
CPython 3.14.5 on CPU 3 produced 1189854432 in 3,234.39 s. Its [reference
key](mandelbrot-4096/mandelbrot/oracle.json) includes the interpreter,
source and arguments. All three outputs matched on every run.

| Program | Process median s | Inner median s | Separate peak KiB | Faster than Codon |
|---|---:|---:|---:|---:|
| Default | 35.44 | 35.37 | 17,664 | 6/6 |
| wrap64 | 37.38 | 36.78 | 132,480 | 6/6 |
| Codon | 76.59 | 76.11 | 138,472 | — |

The constant-width policy retains wider pixel storage. These measurements
use the compiler from the compact list work at f3b772550. Other cores
were active. Compare the interleaved backends within this batch. The
single Python run supplies correctness and an indicative process time.

```sh
mkdir -p "$INPUT/mandelbrot"
cp "$CHECKOUT/bench/codon/mandelbrot.py" "$INPUT/mandelbrot/python.py"
taskset -c 4 python3.14 -B benchmarks/integer_modes.py --apps "$INPUT" \
  --compiler "$IMRE" --clang "$CLANG" --codon "$CODON" --output "$OUT" \
  --case mandelbrot --rounds 6 --skip-instructions
```

To reuse a recorded oracle, pass `--oracles "$ORACLES"` with the matching
keyed JSON saved as `$ORACLES/mandelbrot.json`. An empty cache runs Python.

## Chaos output and allocation costs

The [driver](chaos.py) checks the PPM bytes against CPython 3.14.5
before timing any binary and again on every measured execution. It
also checks the full CPython oracle against the recorded SHA-256.
Only the smaller diagnostic input changes the original constants.
Use the same release-mode Codon binary and Clang 18 for both runs.
Here `BEFORE` is the compiler at 6c50e2b05 and `AFTER` at bb32e2299.
Both use the same edit profile and the same local Ruff checkout at 02f4e34b4.

```sh
for run in full attribution
do
    set --
    if test "$run" = attribution; then set -- --small --callgrind; fi
    taskset -c 4 "$PY314" -IBS benchmarks/rewrite/chaos.py \
        --root "$CODON_CHECKOUT" --codon "$CODON" --timer "$GNU_TIME" \
        --clang "$CLANG" --before "$BEFORE" --compiler "$AFTER" \
        --output "$OUT/$run.json" --rounds 6 "$@"
done
```

[Full images](chaos-ownership/full.json) use 2048² pixels, one million
iterations and seed 1234. Each row reports medians from six runs in
alternating order on one logical CPU. Other CPUs on this host were shared.
CPython's single reference run took 33.58 s and 41,216 KiB.

| Policy | Process s before → after | Peak KiB before → after | Faster pairs |
| --- | ---: | ---: | ---: |
| Python | 4.65 → 3.82 | 53,120 → 14,464 | 6/6 |
| wrap64 | 5.235 → 3.68 | 52,996 → 14,340 | 6/6 |

[Attribution](chaos-ownership/attribution.json) uses 256² and 15,625
iterations. Callgrind counted 209,657,929 → 176,972,415 instructions
in Python mode and 206,850,978 → 175,646,159 with wrapping. Calls to
`GC_malloc_kind` fell from 802,023 to 582,256 in each. Its count
includes calls from other allocator routines. Do not add them together.

Codon 0.20.9 used the paired source at e0cf82cc6. Its full image fails
byte equality. Even after diagnostic UTF-8 to Latin-1 conversion,
1,083,171 pixels differ. The small image differs only in encoding.
Both runs exclude Codon from timings. These are Imre revision comparisons.
