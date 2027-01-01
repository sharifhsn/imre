# Set partition with reusable row storage

In an isolated 12-pair repeat on input 15, Imre with Python integer semantics
finished first in **all 12 pairs** on both process and program time. Median
wall time was 21.435 s for Imre and 25.199 s for Codon. Every run returned
the CPython answer `58443593`. This is a follow-up on a newer build.
The [original release results](../../README.md) stand for that revision.

## Paired timings

Each row gives medians in seconds. The two trials used the same CPU and
executables. Only the three-way trial overlapped builds on other cores.
It compared the new runtime with both the previous runtime and Codon.
The isolated trial measured the new runtime against Codon with builds
and other benchmarks stopped. [All samples](samples.json) include the
execution orders, individual measurements, child usage and binary hashes.

| Trial | Engine | Wall | Inner | Child user | CPU steal |
|---|---|---:|---:|---:|---:|
| Three-way | Previous Imre | 27.552 | 27.535 | 27.304 | 11.425 |
| Three-way | New Imre | 23.956 | 23.945 | 23.075 | 10.560 |
| Three-way | Codon | 31.088 | 31.068 | 30.332 | 14.505 |
| Isolated | New Imre | 21.435 | 21.419 | 21.064 | 9.185 |
| Isolated | Codon | 25.199 | 25.175 | 24.861 | 10.765 |

In the three-way trial the new runtime won 8/12 against the previous
runtime and 10/12 against Codon. The median of the per-round wall-time
ratios was 0.924 against the previous runtime and 0.757 against Codon.
In isolation the ratio to Codon ranged from 0.740 to 0.947 with a median
of 0.809. Steal measures guest scheduling delays on the selected CPU
and can overlap reported CPU time. No time was subtracted. The timing
variance makes a precise estimate of the runtime change difficult.

## Allocation and instruction profile

Each partition extends a row of lists many times. The runtime now keeps
up to two empty row allocations per thread, each with capacity at most
32 slots. A row must have no remaining alias, weak reference or other
observable owner. Its elements are released before the buffer can be
reused. Repeated matches save allocation work while retaining child
ownership checks.

| Input 12, answer `220958` | Previous | New |
|---|---:|---:|
| Callgrind guest instructions | 412,683,485 | 387,211,399 |
| Calls to `_rjem_malloc` | 315,693 | 12,738 |
| Calls to `_rjem_sdallocx` | 315,689 | 12,734 |
| Calls to `imre_list_release` | 1,242,344 | 1,242,344 |
| Calls to `imre_generator_next` | 98,254 | 98,254 |
| Executable bytes | 5,509,016 | 5,505,880 |

The profile shows **6.17% fewer instructions** and 95.97% fewer calls
to the listed allocation entry point. These counts cover one smaller
input. Allocator entry counts omit inlined operations and other allocation
paths. They cannot establish total memory use or the speedup on input 15.

## Reproduction

Use the [source preparation and Codon build](../../README.md) for
`set_partition` at Codon `e0cf82cc`, version 0.20.9, `-release`. Keep
the same timer adaptation. Both Imre executables used compiler
`39246164b` in the edit profile, Clang 18.1.8 and `--opt-level 3`.
Build the dist profile of `imre-runtime-jemalloc` on x86-64 Linux
at `a93ddad1b` and `b940fa5a1`. The only runtime source change between
them was the row-reuse patch. The measured new archive preceded the
test-only additions. Use the [build and Callgrind commands](../README.md)
for both archives and the [instruction profiler](../../../../../PROFILING.md)
to verify the totals. The host reported an Intel Xeon Platinum 8370C.

To repeat the timings from the Imre root, set `BEFORE`, `AFTER` and
`CODON` to the three compiled application paths. Each call discards a
warmup and runs 12 rounds rotating through all permutations, comparing
each result with the reference. Run the two-way trial on a quiet CPU.

```bash
OMP_NUM_THREADS=1 RAYON_NUM_THREADS=1 PYTHONPATH=benchmarks taskset -c 2 python3.14 -B - <<'PY'
from pathlib import Path
from tempfile import TemporaryDirectory
import json, os
from codon_applications import time_case
from integer_modes import exact

commands = {k: Path(os.environ[k.upper()]).resolve() for k in ("before", "after", "codon")}
for label in ("three_way", "isolated"):
    with TemporaryDirectory() as work:
        result = time_case(commands, ["15"], Path(work), 12, exact,
                           (b"58443593", None), resource_samples=True)
    print(label, json.dumps(result))
    commands.pop("before", None)
PY
```
