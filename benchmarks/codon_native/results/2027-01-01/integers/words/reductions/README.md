# Integer list reductions

Both implementations returned the same bytes as CPython 3.14.5 on both
inputs. The ordinary signed list benefited in both modes. Inputs that
require heap integers showed less change. These are opt-in probes and
do not contribute to application standings.

The [compiler](https://github.com/sharifhsn/imre/commit/8c3cffcedd5730eba4a6b1144f8869e74e98831e)
was held fixed. The [new runtime](https://github.com/sharifhsn/imre/commit/d8726f64844958b8769506a50274e98b2ee1b181)
includes the reduction changes and an unrelated POSIX account lookup
change. The [before](before/tools.json) and [after](after/tools.json)
manifests identify all binaries by SHA-256. Both used the distribution
jemalloc archive on Linux x86-64 with Clang 18.1.8.

## What changed

* `sum_words` mutates a list of 4,096 integers before each of 1,024
  reductions. The checksum was `1005518848`. For default semantics, a
  single mask now checks the tag and the signed 32-bit range of every
  input. The reduction removes the accumulated tags once. A length bound
  proves that twice the signed sum fits. If any lane fails the test,
  the exact integer path sees the original inputs.
* The wrap64 loop accumulates biased signed payloads and checks the tag
  bits in parallel. Removing the bias after the reduction is valid modulo
  2⁶⁴. An immediate may use all 63 signed payload bits. A heap value
  triggers a second pass, and an endpoint check avoids speculation for
  many mixed lists. No candidate word is dereferenced during speculation.
* `sum_wide` reduces 513 elements 256 times. Pairs near ±5 × 10¹⁸ keep
  every mathematical partial sum inside i64 while exercising heap
  representations. The checksum was `8388480`. The wrapping runtime
  already supported this case before this experiment.

## Callgrind and process measurements

| Input and policy | Instructions before | After | malloc calls before / after | Peak KiB before / after |
|---|---:|---:|---:|---:|
| Ordinary, Python | 33,516,760 | 12,544,328 | 34 / 34 | 3,360 / 3,124 |
| Ordinary, wrap64 | 38,679,209 | 14,589,793 | 34 / 34 | 3,248 / 3,136 |
| Wide, Python | 15,172,480 | 14,515,215 | 553 / 553 | 3,296 / 3,216 |
| Wide, wrap64 | 3,069,173 | 3,070,271 | 38 / 38 | 3,200 / 3,172 |

The ordinary probe executed 62.6% fewer instructions by default and
62.3% fewer with wrapping. The allocator count is calls to
`_rjem_malloc` at a single layer. Inlined ownership traffic is invisible
to these call counts. Each RSS observation comes from a separate process.
The [ordinary](after/sum_words/summary.json) and
[wide](after/sum_wide/summary.json) records contain executable sizes,
runtime references, compiler-independent input hashes and hot symbols.
On the ordinary input the default and wrap64 executables occupied
5,114,008 and 5,069,360 bytes. The native Codon 0.20.9 executable used
28,512 bytes plus its shared dependencies.

## Timing

The [ordinary](sum_words.json) and [wide](sum_wide.json) comparisons
use 32 rounds of a four-way balanced order on CPU 4. Indices 0 and 1
use Python semantics before and after. Indices 2 and 3 use wrap64 before
and after. The table shows the median within-round ratio of new over old.
A ratio below one favors the new build.

| Input and policy | Process wins | Process ratio | Inner timer wins | Inner ratio |
|---|---:|---:|---:|---:|
| Ordinary, Python | 28/32 | 0.549 | 28/32 | 0.258 |
| Ordinary, wrap64 | 24/32 | 0.817 | 29/32 | 0.494 |
| Wide, Python | 13/32 | 1.034 | 16/32 | 0.989 |
| Wide, wrap64 | 16/32 | 0.999 | 16/32 | 1.009 |

A second comparison used 12 rounds with native Codon. The [ordinary
loop](after/sum_words/samples.json) took median 872 µs by default,
1,141 µs with wrapping and 175 µs in Codon. For the
[wide loop](after/sum_wide/samples.json) the corresponding times were
1,035, 184 and 16 µs. Codon wins both inner timings. Startup dominated
these short processes. Shared-host interference was visible throughout.
Do not compare instrumented instructions directly to inner timings.
They include startup and use a separate portable Codon executable.

## Replay

Use this revision of the driver with the same compiler and the two
runtime archives. The probes supply their own input files. The before
experiment used six rounds. Run from the repository root with a fresh
output directory and the staged Codon application directory in `APPS`.

```bash
export OMP_NUM_THREADS=1 RAYON_NUM_THREADS=1
mkdir -p "$OUT"
for version in before after; do
    runtime="$RUNTIME_BEFORE"
    n=6
    if [ "$version" = after ]; then runtime="$RUNTIME_AFTER"; n=12; fi
    taskset -c 4 "$PY314" -B benchmarks/integer_modes.py --apps "$APPS" \
        --compiler "$IMRE" --runtime "$runtime" --codon "$CODON" \
        --clang "$CLANG" --output "$OUT/$version" --rounds "$n" \
        --case sum_words --case sum_wide
done
for k in sum_words sum_wide; do
    a="$OUT/before/$k"
    b="$OUT/after/$k"
    taskset -c 4 "$PY314" -B benchmarks/compare_four.py \
        "benchmarks/kernels/$k.py" "$a/default" "$b/default" \
        "$a/wrap64" "$b/wrap64" --cycles 8 > "$OUT/$k.json"
done
```

Use `compare_four.paired(data, 1, 0, timer)` and
`compare_four.paired(data, 3, 2, timer)`. Timer 0 measures the process
and timer 1 measures the loop.
