# Record keys and recursive traversal in Go

The signed 64-bit build now uses raw integer fields on isolated records
that flow through typed list appends or implement their own display method.
One intermediate version lost the traversal optimization for those fields.
This experiment captures the regression and the repair. All Imre builds,
CPython and Codon printed `3162`.

## Dynamic work

| Build | Guest instructions | Board.useful | Board.move | Executable bytes | Peak KiB |
|---|---:|---:|---:|---:|---:|
| [Previously measured default](../bounds/after.json) | 11,728,713,787 | 2,313,490,378 | 1,398,568,775 | 5,294,536 | 5,372 |
| [Tagged keys, wrap64](before.json) | 11,899,941,122 | 2,365,594,077 | 1,426,380,724 | 5,265,848 | 5,248 |
| [Raw keys without the fast path, wrap64](without_walk.json) | 16,039,642,037 | 1,903,071,782 | 1,283,030,477 | 5,261,912 | 5,132 |
| [Raw keys with the fast path, wrap64](after.json) | 11,709,059,218 | 2,210,691,865 | 1,457,552,518 | 5,267,032 | 5,532 |
| [Codon, portable trace](../bounds/codon.json) | 4,495,456,232 | — | — | 62,856 | 8,600 |

The intermediate program spent 3.21 billion instructions in the two
`Square.find` frame entries and another 813 million checking remaining
stack space. Looking only at the caller would have suggested an
improvement. The compiler now recognizes the same structural field read
across both storage policies. It can follow unequal raw keys directly.
For tagged keys, unequal heap words may still denote equal integers.
Depth checks, initialized links, the sixteen-step limit and reverse-order
updates still apply.

The repair reduced total instructions by 1.60% from the original wrap64
build. `Board.useful` fell by 6.55%, while `Board.move` rose by 2.19%.
All three wrap64 profiles recorded 1,310,561 calls to `_rjem_malloc`,
6,694,925 list retains, 6,791,825 list releases and 158,969 record
releases. Those counts exclude inlined operations. The change has yet
to reduce allocation traffic. Codon still executes substantially less
work on the portable profile. Its file size excludes dynamic libraries.

## Timing

The [48 timed launches](samples.json) are in twelve rounds of the balanced
four-engine design. One preceding warmup round was discarded. The CPython
3.14.5 reference took 27.327 s. The timed Codon binary uses native CPU
features. All timed binary digests match the executable entries in the
linked profiles.

| Index | Policy | Median process | Median inner timer |
|---:|---|---:|---:|
| 0 | Default reference | 3.609 s | 3.599 s |
| 1 | Earlier wrap64 | 3.653 s | 3.643 s |
| 2 | Repaired wrap64 | 4.071 s | 4.055 s |
| 3 | Codon 0.20.9 | 2.270 s | 2.242 s |

The repaired build won 7/12 process pairs against the earlier wrap64
build (median within-round ratio 0.951), 6/12 against default (1.004)
and 1/12 against Codon (1.712). The ratio of separate medians and
the median of paired ratios can point in different directions. A
per-CPU counter recorded up to 4.38 seconds of steal during one process.
Compiler work ran on other cores. This is evidence of a lower instruction
count, with no reliable wall-time win.

## Replay

Use the [Go workflow](../bounds/README.md) and the same staged source,
Clang 18.1.8 and jemalloc runtime. The [reduction study](../reductions/before/tools.json)
identifies this runtime by digest. Keep the default and native Codon
references from that workflow. Compile each of the following revisions
with `-C int-overflow=wrap64` and collect an instruction trace.

* Build the baseline at [e546b9041](https://github.com/sharifhsn/imre/commit/e546b9041b1b159e3bdd9c82b884945298d685a1).
* Reproduce the regression at [8c3cffced](https://github.com/sharifhsn/imre/commit/8c3cffcedd5730eba4a6b1144f8869e74e98831e).
* The repair is [782ddca37](https://github.com/sharifhsn/imre/commit/782ddca373a431299a46e784f3ebbf7fce0566de). The measured build included concurrent frontend changes.
  A rebuild with [39475611d](https://github.com/sharifhsn/imre/commit/39475611de147d4451a3ec134b64775378d45c64) reproduced the measured LLVM and machine code section byte for byte.

For the timing step substitute the following command. Each positional
executable corresponds to one row of the timing table.

```bash
export OMP_NUM_THREADS=1 RAYON_NUM_THREADS=1
taskset -c 4 "$PY314" -B benchmarks/compare_four.py "$APPS/go/python.py" \
    "$DEFAULT" "$WRAP_BEFORE" "$WRAP_AFTER" "$CODON_GO" --cycles 3 > "$OUT/samples.json"
```

Use `compare_four.paired(data, 2, j)` for each of 0, 1 and 3.
Use Callgrind 3.24.0 with instruction and jump collection. Inspect
`functions.tsv` before assigning symbol names. In this trace the
recursive function is `fn_8` and its full frame is `fn_8.frame`.
