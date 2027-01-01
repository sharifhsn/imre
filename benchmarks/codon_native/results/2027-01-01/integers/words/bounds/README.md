# Integer fields and recursion in Go

The [default build](https://github.com/sharifhsn/imre/commit/7fc2b47544dbb12fae792b1456d31c8933f960eb)
prints the CPython result `3162` and uses 5.37% fewer guest instructions
than [the earlier build](https://github.com/sharifhsn/imre/commit/4e4a368440ffe1b56f64f32966a5c427fa576acb).
**Codon still wins** on this input. The experiment separates a change in
storage, a change in recursion accounting and the opt-in integer policy.
There were also unrelated frontend commits between the endpoint builds.

## Dynamic counts

The same distribution runtime with jemalloc was linked into the Imre builds.
Each profile includes the executable digest, emitted LLVM digest, measured
peak RSS in KiB, physical machine code counts, dynamic opcodes and observed
calls. RSS comes from one process per row. Callgrind attributes inlined code
to its containing symbol. The last two columns show the size and memory
of the timed build.

| Build | Guest instructions | ZobristHash.update | Board.useful | Board.move | Bytes | KiB |
|---|---:|---:|---:|---:|---:|---:|
| [Earlier default](before.json) | 12,393,756,566 | 805,154,238 | 2,438,854,276 | 1,475,912,788 | 5,295,696 | 5,100 |
| [Field proof only](fields.json) | 12,047,425,429 | 466,814,307 | 2,453,049,938 | 1,492,958,972 | 5,296,776 | 5,260 |
| [Field proof and frame accounting, default](after.json) | 11,728,713,787 | 466,814,307 | 2,313,490,378 | 1,398,568,775 | 5,294,536 | 5,372 |
| [Same revision, wrap64](wrap64.json) | 11,927,525,561 | 466,814,307 | 2,363,745,400 | 1,423,449,012 | 5,251,096 | 5,472 |
| [Codon, portable trace](codon.json) | 4,495,456,232 | — | — | — | 62,856 | 8,600 |

The Codon timed program uses native CPU features and shared libraries.
The portable build uses `--disable-native --mcpu=x86-64 --mattr=+sse2` to
stay within Valgrind's instruction set. The portable count cannot be
interpreted as the hardware count for the timed executable. The small
executable size excludes the shared runtime.

The hash update shrank from 202 to 142 static machine instructions.
Both versions execute zero out-of-line integer helper calls in that
method. Looking only for helper symbols would miss the improvement.
The baseline, new default and wrap64 each made 1,310,561 calls to
`_rjem_malloc`, 6,931,126 to `imre_list_retain`, 6,796,825 to
`imre_list_release` and 158,969 to `imre_record_release`. These are
selected calls. Inline reference count operations are outside these counts.

### Why wrapping can still cost more

The default proof already covers the hot XOR operations. In the emitted
LLVM, the new default contains 3 calls each to `low_word` and `wrap_word`.
The relaxed build contains 29 and 13 respectively, counting sites before
inlining. In `Board.useful` the timestamp comparison extracts both words
and the wrapping add/sub helpers still accept tagged inputs. Source-level
`int` alone does not establish an unboxed ABI.

The two board methods grow from 947 and 1,185 static instructions to 1,190
and 1,459 with wrapping. Together they account for 75,135,259 of the
198,811,774 extra instructions. The trace of `Board.useful` alone has
20,248,644 more arithmetic right shifts and 22,036,705 more `movabs`
instructions. This points to the cost of conversions. A whole-function
count cannot uniquely assign the rest of the difference to any one pass.

## Wall time

One CPython 3.14.5 process took 22.285 s. Every native warm-up and timed
launch matched it. [Raw paired measurements](samples.json) include both
process and application times. One round contains all four builds. Four
consecutive rounds balance each position and each ordered pair of adjacent
builds within rounds. CPU 4, one thread, one excluded warm-up round and
four cycles gave 16 observations per build.

| Index | Build | Median process ms | Median application ms | Wins vs earlier default | Median paired time / earlier |
|---:|---|---:|---:|---:|---:|
| 0 | Earlier default | 3,558.82 | 3,553.61 | — | 1.000 |
| 1 | New default | 2,592.08 | 2,582.73 | 10/16 | 0.952 |
| 2 | New wrap64 | 3,505.60 | 3,492.27 | 9/16 | 0.973 |
| 3 | Codon native | 1,851.55 | 1,805.34 | — | — |

The median of **within-round** ratios is more informative here than a
ratio of standalone medians. Default beat Codon once in 16 rounds and
its median paired time was 1.766 times Codon's. Wrapping beat new default
in 5/16 rounds and took 1.125 times as long on the paired median. The
pinned virtual CPU recorded up to 7.2 s of steal time during a launch.
That is a coarse CPU counter, so no time was subtracted. Treat the wall
results as noisy. This run does not establish a repeatable wall-time gain.

### Earlier experiments

Three cohorts compared the earlier default with just the field proof.
For index 1 the timing and profiling binaries have identical LLVM and
`.text` sections, with different file digests. Their code section SHA-256
is `a61b88fa6f64394706c0a11341793d5ca2af5bd9c980ec8a1d55ce6327f0cd43`.

| Samples | Earlier ms | Field proof ms | Field proof wins | Median paired ratio | Indices 2 and 3 |
|---|---:|---:|---:|---:|---|
| [A](fields-a.json) | 3,068.02 | 3,275.03 | 4/12 | 1.082 | Wrap64 and native Codon |
| [B](fields-b.json) | 2,750.96 | 2,936.34 | 5/16 | 1.063 | Wrap64 and native Codon |
| [C](exploration.json) | 2,835.31 | 2,782.85 | 9/16 | 0.960 | Two experimental LLVM substitutions |

C tested a branch-free projection of two nonnegative encodings and a
special carrier for a private list builder. They were local experiments
on this program and are excluded from the compiler comparison. The
[branch-free version](branchless.json) shortened the static hash update
to 130 instructions but increased its dynamic count to 493,918,146.
Neither experiment was adopted.

## Reproduction

Follow the [integer policy setup](../../../../../../PROFILING.md#comparing-integer-policies)
and build the two linked commits into separate compiler paths. Keep
`RUNTIME` fixed, use Clang 18.1.8, Codon 0.20.9 at `e0cf82cc`, and set
`APPS` to the staged application directory. Input digests are in the
profiles. Run from the Imre root with a fresh output directory.

```bash
export OMP_NUM_THREADS=1 RAYON_NUM_THREADS=1
mkdir -p "$OUT"
for mode in before after wrap64; do
    compiler="$AFTER"
    flags=()
    if [ "$mode" = before ]; then compiler="$BEFORE"; fi
    if [ "$mode" = wrap64 ]; then flags=(-C int-overflow=wrap64); fi
    mkdir "$OUT/$mode.stages"
    IMRE_STAGES="$OUT/$mode.stages" "$compiler" build "$APPS/go/python.py" \
        --no-cache --quiet --opt-level 3 --clang "$CLANG" --runtime "$RUNTIME" \
        "${flags[@]}" --emit-llvm "$OUT/$mode.ll" -o "$OUT/$mode"
    valgrind --tool=callgrind --dump-instr=yes --collect-jumps=yes \
        --callgrind-out-file="$OUT/$mode.cg" "$OUT/$mode"
done
"$CODON" build -release "$APPS/go/codon.codon" -o "$OUT/codon"
taskset -c 4 "$PY314" -B benchmarks/compare_four.py "$APPS/go/python.py" \
    "$OUT/before" "$OUT/after" "$OUT/wrap64" "$OUT/codon" --cycles 4 > "$OUT/samples.json"
PYTHONPATH=benchmarks "$PY314" -B - "$OUT/samples.json" <<'PY'
import json, sys
from compare_four import paired
data = json.load(open(sys.argv[1]))
for pair in [(1, 0), (2, 0), (2, 1), (1, 3), (2, 3)]:
    print(pair, paired(data, *pair))
PY
```

Use `integer_modes.machine_code` and `integer_modes.symbol_counts` with
the corresponding `functions.tsv` to locate the surviving bodies. Here the
hash update, move and truth-only useful clone were `fn_16`, `fn_21` and
`fn_38` respectively. Recheck the names when changing revisions.
