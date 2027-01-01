# Go replay with one compiler and three native list implementations

Use the [application setup](../README.md) and the unmodified `go/python.py`
from Codon `e0cf82cc`. These are diagnostic runtime comparisons, separate
from the release scoreboard. The compiler, Clang 18, input and target
stayed fixed. Every process returned the CPython score **3162**. The
Codon executable SHA-256 matches the one in the main application run.

## What changed

Callgrind 3.24.0 measured 8,150,909 calls to `imre_seq_borrow` and
13,299,232 to `imre_list_set`. Direct sequence storage can lend an
in-bounds word without inspecting deferred rows. An integer overwrite can
use the old and new immediate tags without a list-wide proof. Negative
indices, heap values, invalid slots and stronger i32 proofs stay on the
checked path. The first write experiment increased the number of instructions
after the compiler saved extra registers. The second moved that work out of
the common path. Reproduce instruction counts with the
[Callgrind workflow](../../../../PROFILING.md).

| Runtime | Instructions | Borrow share | Store share |
| --- | ---: | ---: | ---: |
| `528533f62` | 12,714,584,622 | 2.82% | 3.35% |
| `70860d9ec` with direct reads | 12,583,756,529 | 1.81% | 3.38% |
| Discarded combined write experiment | 12,599,907,334 | — | 3.48% |
| `fd79447bc` with the smaller direct store | 12,496,378,493 | 1.83% | 2.77% |

## Time and variability

Both runs pinned one CPU and discarded one warmup per engine. Each
complete permutation ran equally often. Times are medians in milliseconds.
Process time includes startup. Execution time comes from the program.
CPU time sums child user and system time per sample. Steal time is a
coarse, per-core scheduling indicator. It can overlap reported intervals.
Do not subtract it from the timing samples.

| Run | Engine | Process | Execution | CPU | Steal |
| --- | --- | ---: | ---: | ---: | ---: |
| [12 rounds](three-way.json) | Before | 1842.40 | 1833.08 | 1811.5 | 245 |
| | After | 1856.53 | 1850.09 | 1854.4 | 275 |
| | Codon | 1145.64 | 1130.19 | 1134.3 | 175 |
| [24 rounds](paired.json) | Before | 1816.61 | 1812.03 | 1786.0 | 215 |
| | After | 1745.52 | 1742.31 | 1745.0 | 165 |

The revised write path took fewer instructions. The timing evidence is
inconclusive. It won 5/12 and 11/24 paired rounds. The median of the
per-round after/before ratios was 1.041 and 1.002 respectively. A ratio
above one means the new build took longer. **Codon still leads on Go.**

## Reproduce

Set `CHECKOUT` to the Codon checkout and `CODON_GO` to its validated Go
executable from the application harness. In a fresh output directory set
`OUT` to its absolute path. These commands use Linux x86-64 with git,
Rust 1.101 and Clang 18. Set `GO_SOURCE` to the checkout's Go Python file.
Its SHA-256 must equal the one in the sample files.

```bash
set -euo pipefail
target=x86_64-unknown-linux-gnu
for rev in 59953955e 528533f62 70860d9ec fd79447bc; do
    mkdir "$OUT/$rev"
    git archive "$rev" | tar -x -C "$OUT/$rev"
done
(cd "$OUT/59953955e" && cargo build --target-dir target --locked --profile edit -p imre-compiler --bin imre)
for rev in 528533f62 70860d9ec fd79447bc; do
    (cd "$OUT/$rev" && cargo build --target-dir target --locked --profile dist --target "$target" -p imre-runtime-jemalloc)
    "$OUT/59953955e/target/edit/imre" build "$GO_SOURCE" --no-cache \
        --runtime "$OUT/$rev/target/$target/dist/libimre_runtime_jemalloc.a" \
        --clang clang-18 --opt-level 3 -o "$OUT/go-$rev"
done
export OUT CODON_GO
taskset -c 1 python3.14 - <<'PY'
import json, os, sys, tempfile
from pathlib import Path
sys.path.insert(0, "benchmarks")
from codon_applications import time_case
def reject(expected, actual):
    raise AssertionError((expected, actual))
out = Path(os.environ["OUT"])
commands = {"before": out / "go-70860d9ec", "after": out / "go-fd79447bc",
            "codon": Path(os.environ["CODON_GO"]).resolve()}
for name, count in [("three-way", 12), ("paired", 24)]:
    with tempfile.TemporaryDirectory() as tmp:
        report = time_case(commands, [], Path(tmp), count, reject, (b"3162", None),
                           resource_samples=True)
    with (out / (name + ".json")).open("x") as stream:
        json.dump(report, stream, indent=2)
    commands.pop("codon", None)
PY
```
