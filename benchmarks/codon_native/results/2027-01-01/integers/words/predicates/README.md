# Go after specializing truth-only calls

Imre [637eeeead](https://github.com/sharifhsn/imre/commit/637eeeeada0276cdeff8cee1c2971df9ee3532f3)
can return a single native boolean from a function whose callers only
test truth. The general function keeps the full Python result if any code
needs it. This applies to both integer policies. In Go the hot predicate
has a mixture of boolean and integer returns.

All four builds and CPython printed `3162`. The comparison uses the
[tools](tools.json), [samples](go/samples.json) and
[profiles](go/summary.json) from this revision. RSS is a separate process
measurement. File sizes exclude shared libraries. The portable Codon build
provides instruction counts, the ordinary build provides native timings.
The single CPython reference took 27.55 seconds and peaked at 14,720 KiB.

| Policy | Median wall ms | KiB peak RSS | File bytes | Callgrind instructions |
| --- | ---: | ---: | ---: | ---: |
| Imre default | 3,271.11 | 5,400 | 5,300,512 | 12,364,753,524 |
| Imre wrap64 | 3,635.79 | 5,528 | 5,258,328 | 12,449,470,225 |
| Codon | 2,367.85 | 8,640 | 62,856 | — |
| Codon portable | — | 8,632 | 58,760 | 4,495,461,356 |

Wrapping won 2 of 12 pairs against default Imre. Its median paired
wall ratio was 1.097. Both policies trail Codon.

## What changed

The [previous builds](../updates/README.md) used an earlier frontend and
the same Go input. The optimized function now appears as `fn_38` in the
machine code. The earlier one was `fn_24`. Physical self counts include
inlined callees. The two `Board.move` counts stayed unchanged.

| Policy | Previous Board.useful | Current Board.useful | Whole-program reduction | Previous / current static instructions in Board.useful |
| --- | ---: | ---: | ---: | ---: |
| Default | 2,346,530,598 | 2,328,175,494 | 131,629,904 (1.05%) | 1,033 / 989 |
| Wrap64 | 2,415,384,143 | 2,383,232,903 | 146,367,590 (1.16%) | 1,286 / 1,250 |

The current Imre runs each recorded 1,310,565 calls to `_rjem_malloc`,
6,931,126 list retains, 4,215,766 union retains, 48,600 integer retains
and 48,601 integer releases. Counts refer to those entry points and omit
inline operations. The narrower return alone leaves the primary ownership
costs in place.

To limit drift, a separate run alternating the previous and current saved
executables measured each policy on one logical CPU. The [default trial](go/paired-default.json)
won 6 of 12 pairs (median current / previous wall time 0.975), the
[wrap64 trial](go/paired-wrap64.json) won 3 of 12 (1.125).
These samples do not establish a speedup. Even the regular Codon median
shifted from 1.58 to 2.37 seconds across the independent sessions.

## Reproduce

Use the [integer profile recipe](../../README.md#reproduction) at the
two linked revisions with `--case go --rounds 12`. Retain both output
directories. With the current benchmark scripts, run

```sh
for mode in default wrap64; do
  taskset -c 3 python3.14 -IB benchmarks/compare_saved_integer.py \
    "$PREVIOUS/go" "$CURRENT/go" --rounds 12 --mode "$mode" >"paired-$mode.json"
done
```
