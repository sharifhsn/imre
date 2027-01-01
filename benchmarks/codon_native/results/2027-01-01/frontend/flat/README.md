# One Ruff and ty revision across Imre

The runtime-only [first step](../README.md) left the compiler on an older
AST. This compares the compiler at [160eb0f9e](https://github.com/sharifhsn/imre/commit/160eb0f9e086300ebed46990ef604675f8cfe91c)
with [c0cad481d](https://github.com/sharifhsn/imre/commit/c0cad481dc11b599f90436bda4707b973118a8d4).
Both use default Python integer semantics. The new revision uses a single
[flat parser and ty graph](https://github.com/sharifhsn/ruff/commit/591ce9d856ba5c02ddc33de5245d77cdc51380cf).
The generated Python AST still needs a projection into CPython's schema.

## Findings

The change simplifies ownership of syntax and removes a second dependency
graph. It increased the cost of a check in the edit profile. A Go check used
19.4% more instructions. Native builds of the synthetic program had lower
sample medians but large variation. These measurements do not establish a
native build speedup. They do not measure an optimized release compiler.

| Workload | Pairs | Before ms | Flat ms | Paired ratio | Flat faster | Before KiB | Flat KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Go check | 14 | 514.42 | 752.95 | 1.439 | 1 | 69,608 | 77,746 |
| Black check through the same refusal | 4 | 24,553 | 33,184 | 1.369 | 0 | 173,080 | 166,272 |
| Live cold | 12 | 285.03 | 372.58 | 1.033 | 6 | 60,686 | 66,454 |
| Live unchanged | 12 | 61.26 | 137.77 | 1.605 | 2 | 62,464 | 68,152 |
| Live edit | 12 | 94.92 | 119.48 | 1.403 | 4 | 62,540 | 68,212 |
| Build cold | 12 | 3,829.66 | 3,470.48 | 0.870 | 7 | 173,214 | 172,692 |
| Build cache hit | 12 | 67.05 | 37.92 | 0.887 | 9 | 17,990 | 18,322 |
| Build edit | 12 | 1,305.81 | 724.64 | 0.762 | 7 | 173,132 | 173,000 |

Wall and peak RSS columns show medians. Ratios are medians of flat divided
by before **within each pair**. Lower is better. The live measurements use
the same process and cumulative high-water memory across the three states.
Each build uses a fresh process and includes its largest child. Order
alternates. The first and last Go checks used different compiler order.
Both Go and Black used more CPU time in every pair. The first diagnostic
remained identical in all Black checks at the conditional import in
`platformdirs/__init__.py`, line 46. This measures incomplete checking only.

| Artifact | Before bytes | Flat bytes |
| --- | ---: | ---: |
| Edit compiler | 126,119,192 | 140,612,624 |
| Live recheck driver | 125,871,328 | 135,839,376 |
| Dist runtime archive | 106,158,314 | 106,170,922 |
| Linked 25-file program | 5,086,592 | 5,087,264 |

The Rust dependency change required a 21m14s compiler and examples build
with a 3,078,272 KiB process high-water mark. Dependency artifacts outside
the Ruff and ty revision were warm. Two subsequent compiler edits took
84 and 100 seconds including linking both examples. The test builds took
93 and 119 seconds after the lock cleared. Other jobs were active. These
are observed iteration costs, not a paired Rust rebuild experiment.

## Attribution

Callgrind 3.24 counted 588,739,469 and 702,872,064 instructions in fresh Go
checks on CPU 3. Both traces reconcile exclusive instruction counts to the
trace total. The VM allowed only 7 to 8 samples through the native timing
sampler. Those samples are insufficient for attribution.

The cost assigned to functions classified under `ruff_python_ast` increased
from 13.41 to 108.84 million instructions. This grouping uses the first
matching crate in a demangled physical symbol and can include monomorphized
code. In the flat trace, the name pool read accounted for 11.22 million
self instructions. `Checker::is_class_receiver` alone called the name
accessor 30,858 times. `non_call_expr` repeatedly read an attribute and
its spelling during dispatch. The edit profile optimizes dependency crates
but still instantiates generic accessors in unoptimized compiler code.
Investigate repeated visits and the optimized profile separately.

## Reproduce

Use Linux x86-64, Rust 1.101, CPython 3.14.5, Clang and LLD 18.1.8,
`RAYON_NUM_THREADS=1` and the [two-build setup](../README.md#reproduce).
Run the 12-round command on CPU 1. The old recheck example here was linked
directly against its existing edit library. [Raw results](revisions.json)
include the hashes, cache events and program output. Each revision produced
660, 660 and 661 in order.

Use [the pinned Codon inputs](../../integers/README.md#reproduction) and
[the Black environment](../../../../../black/README.md). Set `GO` to the
serial Go Python application, `SITE` to the wheel directory and `STDLIB` to
the directory with the two original CPython tokenizer files. The checker
validates byte-identical stdout, stderr and exit codes on every repetition.

```bash
export RAYON_NUM_THREADS=1
both=("$OLD/edit/imre" "$NEW/edit/imre")
driver=benchmarks/frontend_checks.py
taskset -c 4 python3.14 -IB "$driver" --output go.json --rounds 14 \
    "${both[@]}" "$GO" --reachable-only
taskset -c 4 python3.14 -IB "$driver" --output black.json --rounds 4 \
    --diagnostic 'from .android import Android as PlatformDirs' \
    "${both[@]}" "$SITE/black/__main__.py" --module-root "$SITE" \
    --site-packages "$SITE" --stdlib-dir "$STDLIB" --reachable-only
for side in OLD NEW; do
    taskset -c 3 valgrind --tool=callgrind --compress-strings=yes \
        --callgrind-out-file="$side.cg" "${!side}/edit/imre" check "$GO" --reachable-only
done
```

[Go trials](go.json) and [Black trials](black.json) include the SHA-256 of
the entry file and each compiler, ordered samples, CPU time and peak RSS.
The revision and application trials overlapped on different pinned CPUs
on a shared Xeon Platinum 8370C host. The last revision trials also
overlapped profiling on CPU 3. Individual live cold ratios ranged from
0.24 to 10.6. Repeat in isolation before drawing conclusions from small
wall time differences.
