# Set partition runtime experiments

The [release comparison](../README.md) still counts this as a loss.
A [subsequent row-storage change](rows/README.md) won 12 of 12 isolated
pairs and cut instructions on the diagnostic input by 6.17%.

The earlier pending-exception experiment below won 8 of 12 pairs by
process time, with only a 1.1% difference between medians. The two median child user times were
17.210 and 17.206 seconds. Timing noise is large enough to reverse the
ranking. [All samples](samples.json) include the four-way exploration
and the subsequent losing repeat.

| Trial | Runtime | Pairs faster | Imre wall s | Codon wall s | Imre inner s | Codon inner s |
|---|---|---:|---:|---:|---:|---:|
| Exploration | base | 0/4 | 18.901 | 17.456 | 18.871 | 17.427 |
| Same rounds | sort | 2/4 | 17.230 | 17.456 | 17.220 | 17.427 |
| Same rounds | resume | 3/4 | 16.824 | 17.456 | 16.807 | 17.427 |
| Repeat | resume | 3/10 | 17.103 | 16.277 | 17.091 | 16.234 |
| Single pass | rows | 6/8 | 16.325 | 18.517 | 16.320 | 18.506 |
| Isolated | pending | 8/12 | 17.258 | 17.451 | 17.249 | 17.434 |

## Changes under test

One Imre compiler built from `7f7ae9ba6` compiled the same Python input at
`-O3` for all five builds. Each subsequent row below adds one runtime
change. The runtime versions identify the relevant implementation commits.
The JSON includes the exact archive and executable hashes.

| Variant | Runtime change | Guest instructions on input 12 |
|---|---|---:|
| base | `7f7ae9ba6` | — |
| sort | `cc7bf2080` stable in-place sorting of small runs | — |
| resume | `734e1733d` avoid redundant exception-state transfers | 435,235,656 |
| rows | `68121f88f` fill one reserved list in a single traversal | 417,245,133 |
| pending | `bd6f5745b` check for pending exceptions before exchanging owners | 411,437,080 |

Callgrind recorded 5.47% fewer instructions between resume and pending.
Each run returned the CPython result `220958`. These counts apply to the
smaller diagnostic input. They do not measure cache misses, elapsed time
or the instruction count of Codon. The [profiler notes](../../../../PROFILING.md)
explain address attribution across stack switches. For the in-place sort
the fallback still uses fallible scratch storage as discussed in
[direct string sorting](https://github.com/astral-experiments/imre/pull/385)
and [suffix keys](https://github.com/astral-experiments/imre/pull/440).

## Reproduction and limits

Use the source, Codon release, CPython oracle and environment in the parent
report. Build the compiler with the edit profile, and each runtime with
`cargo build --locked --profile dist --target x86_64-unknown-linux-gnu -p imre-runtime-jemalloc`.
Use a fresh directory per variant containing the same `python.py`.

```bash
mkdir stages
IMRE_STAGES="$PWD/stages" "$IMRE" build python.py --no-cache --runtime "$RUNTIME" \
  --clang "$CLANG" --opt-level 3 --emit-llvm app.ll -o imre
valgrind --tool=callgrind --dump-instr=yes --collect-jumps=yes \
  --callgrind-out-file=trace ./imre 12
```

The diagnostic trials ran input 15 with no untimed warmup. After every
subprocess they checked for a zero exit code, empty stderr, the exact
CPython answer `58443593` and a second line containing the inner time.
Use the order in each series. Rotate the initial binary order left by
one position every two rounds and reverse on odd rounds. Measure from
before launch to receipt of output with `perf_counter_ns`. Record child CPU
and involuntary switches with `getrusage(RUSAGE_CHILDREN)` around the interval.
The last series ran on CPU 0 with no other builds in this workspace.
The earlier trials on CPU 1 could overlap builds on other cores.

The per-CPU steal counter in Linux increased by median values of 4.495 and
4.085 seconds in the isolated series. It is a guest scheduling observation
and can overlap accounted process time. Never subtract it from wall time.
For an independent release comparison with a warmup and alternating order,
use the function in the parent report with the updated harness.

```bash
measure_apps --samples 12 --resource-samples --only set_partition --output "$OUT/repeat"
```
