# Codon applications on 1 January 2027

Imre compiled all 12 applications in the pinned upstream catalogue. Eleven
produced the CPython output in both compilers and qualify for timing. The
first run gave Imre the lower median wall time on 10 of those 11. **Go
remains slower. Set partition needs separate attention.** The extra historical
`sum` program has a wall-time win and an inner-loop loss. It is outside the
current catalogue.

## Single-core measurements

These are medians in **milliseconds**. Each ratio divides the faster
validated Codon median by the Imre median, independently for each metric.
Values above one favor Imre. The pairs column counts rounds in which Imre
finished sooner than that Codon variant. Wall time covers the process.
Inner time is the interval measured inside the program, whose boundaries
vary with the workload.

| Program | Wall Imre | Wall Codon | Ratio | Faster pairs | Inner Imre | Inner Codon | Ratio |
|---|---:|---:|---:|---:|---:|---:|---:|
| binary trees | 2,977.218 | 27,253.367 | 9.154× | 6/6 | 2,947.469 | 27,183.334 | 9.223× |
| fannkuch | 8,877.637 | 12,008.148 | 1.353× | 6/6 | 8,863.780 | 11,974.355 | 1.351× |
| float | 334.245 | 1,774.636 | 5.309× | 6/6 | 322.836 | 1,728.810 | 5.355× |
| go | 3,119.780 | 1,733.496 | 0.556× | 0/6 | 3,108.797 | 1,700.849 | 0.547× |
| mandelbrot | 49,747.379 | 89,435.596 | 1.798× | 6/6 | 49,122.579 | 89,225.321 | 1.816× |
| nbody | 3,300.624 | 4,155.784 | 1.259× | 6/6 | 3,286.415 | 4,115.169 | 1.252× |
| set partition | 17,628.956 | 18,071.372 | 1.025× | 1/6 | 17,622.752 | 18,046.034 | 1.024× |
| spectral norm | 54.762 | 877.700 | 16.027× | 6/6 | 47.948 | 861.151 | 17.960× |
| primes | 3,692.519 | 14,935.190 | 4.045× | 6/6 | 3,687.250 | 14,903.548 | 4.042× |
| word count | 420.503 | 619.798 | 1.474× | 6/6 | 410.805 | 607.471 | 1.479× |
| sum | 2.884 | 10.500 | 3.641× | 6/6 | 0.056625 | 0.038743 | 0.684× |
| taq | 8,340.025 | 15,957.297 | 1.913× | 6/6 | 7,940.359 | 15,927.942 | 2.006× |

[Six-round data](all/apps_one.json) includes every pair, execution order,
source adaptations, the binaries' hashes, input hashes and result checks.
All timed native outputs matched the CPython reference byte for byte after
removing the timing line. The harness checks the full output again on each
repeat. CPython supplied correctness oracles. These runs did not time it.

- **Go** took about 1.80 times Codon's wall time. The later
  [instruction profiles](../../../PROFILING.md#exact-instruction-counts-on-linux)
  use a different compiler checkpoint. They help identify work in the
  generated code and cannot replace paired timings.
- **Set partition** won just one of six pairs in this sample. Omitting a
  single pair can take its median ratio down to 0.955. The last two Imre
  observations exceeded 22 seconds. Keep all six observations.
  The [isolated repeat](isolated/apps_one.json) ran 12 pairs without
  competing builds. Imre lost all 12. Wall medians were 15,461.312 ms
  against 14,661.543 ms. Inner times were 15,456.713 and 14,651.476 ms.
  Count the current catalogue as **nine leads, two losses and one failed
  comparison** on this release. The repeat rebuilt the application from
  identical source using the same compiler and runtime. See each file for
  binary hashes. [Later runtime experiments](partition/README.md) include
  a 12-pair follow-up and smaller instruction-count probes. The
  [row-reuse build](partition/rows/README.md) subsequently beat Codon
  in all 12 isolated pairs with Python integer semantics. That result
  covers this workload alone on a newer revision.
- **Sum** spent under 60 microseconds in the measured body of each engine
  at the median. Its 3.64× process ratio says little about arithmetic.
- **Chaos** is excluded. The Imre binary matched the 2048×2048 CPython
  PPM including its header. Codon disagreed on 1,083,171 of 4,194,304
  pixels. [Image evidence](chaos.json) records the hashes and pixel counts.
  A different image is a failed validation even if it takes less time.
- **Codon variants** include the dedicated implementation and, where
  available, the shared serial source. The serial source was faster for
  fannkuch and primes. Codon rejected the extra serial builds of binary
  trees (recursive field type), Go (late `neighbours` field) and Chaos
  (`__mul__` lookup). Their dedicated implementations built.

## Conditions and reproduction

The release build is [Imre 9ee51c4ed](https://github.com/sharifhsn/imre/commit/9ee51c4ed4f6bdbdbf7d3b9e739f30e58cb55673)
from [CI run 53095745871](https://github.com/sharifhsn/imre/actions/runs/53095745871),
Linux x86-64 with the bundled jemalloc runtime, default Python integer
semantics, Clang 18.1.8 and `-O3`. The source and catalogue use
[Codon e0cf82cc](https://github.com/exaloop/codon/commit/e0cf82cc62ac48e70a458a2d4c6886410482be51).
The Codon binary is 0.20.9 with `-release`. Match the tool and runtime
hashes in the JSON before reusing the measurements as a baseline.

The host reported an Intel Xeon Platinum 8370C on Linux x86-64 and glibc
2.41. The harness and both engines shared one pinned logical CPU with
one OpenMP thread. Compilation and other work on different CPUs could
still affect frequency or shared caches. A host interruption occurred
after the spectral norm measurements. Only full case records survived
into the comparison. Primes, word count and sum used a new six-round run.
TAQ ran separately. The combined file records the source report digests
and which cases came from each. Directory paths and build logs are omitted.

Start at the Imre revision above with CPython 3.14.5. Set `IMRE`, `RUNTIME`,
`CLANG` and `CODON` to the compiler and archive paths, `CHECKOUT` to the
pinned Codon source and `RUFF` to a Ruff checkout containing `c91f079d`.
Use an empty `OUT` directory and set `TAQ` to the
[uncompressed July 2026 sample](https://ftp.nyse.com/Historical%20Data%20Samples/DAILY%20TAQ/EQY_US_ALL_NBBO_20260701.gz).
The harness reads the first ten million lines. The text generator
checks the exact source corpus digest. The original measurements reused
the harness's keyed reference builds and oracle cache. A fresh directory
regenerates them. The unmodified upstream sources and documented literal
adaptations are identified in each case.

```bash
export PYTHONHASHSEED=0 OMP_NUM_THREADS=1
mkdir -p "$OUT"
python3.14 benchmarks/codon_native/word_corpus.py \
  --codon-checkout "$CHECKOUT" --ruff-checkout "$RUFF" --output "$OUT/words.txt"

measure_apps() {
    taskset -c 1 python3.14 benchmarks/codon_applications.py \
      --compiler "$IMRE" --runtime "$RUNTIME" --clang "$CLANG" \
      --codon "$CODON" --checkout "$CHECKOUT" --omp-threads 1 \
      --taq-source "$TAQ" --word-source "$OUT/words.txt" \
      --oracles "$OUT/oracles" --codon-builds "$OUT/references" "$@"
}
measure_apps --samples 6 --output "$OUT/all" --only binary_trees chaos \
  fannkuch float go mandelbrot nbody set_partition spectral_norm \
  primes word_count sum taq
measure_apps --samples 12 --output "$OUT/isolated" --only set_partition
```

From a checkout containing the reports, use the audit tool for each file.
It includes build and validation failures in its diagnostics.

```bash
reports=benchmarks/codon_native/results/2027-01-01
python3.14 benchmarks/codon_native/score.py "$reports/all/apps_one.json"
python3.14 benchmarks/codon_native/score.py "$reports/isolated/apps_one.json"
```
