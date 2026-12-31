# Codon application measurements on 31 December 2026

Imre built 11 of 13 applications at [`2a0c18d7`](https://github.com/sharifhsn/imre/commit/2a0c18d7d127e2f7fbd36575a8cb55edb7ca7c35).
All 11 produced the same output bytes as CPython after removing the timer.
Each had lower median wall and execution times than the fastest validated
Codon variant. **The lead on set partition is sensitive to one round.**
Imre won three of six rounds. Omitting one paired round can move the
wall-time ratio from 1.028 to 0.983.

The [main report](apps.json) retains two Imre build failures. Go stopped
on field discovery and Chaos on `__add__`. Codon ran binary trees from
its own source and could not build the extra serial variant from Python.
The NumPy 2.4.6 import probe failed in `_globals.py`, leaving the 53
NPBench kernels untested. These measurements do not establish a sweep.

## Wall time in milliseconds

The final column counts rounds where Imre was quicker than the Codon
variant with the lowest median. Fannkuch used the serial variant. Primes
used the parallel source with one OpenMP thread. Labels refer to Codon's
[benchmark suite](https://github.com/exaloop/codon/tree/e0cf82cc62ac48e70a458a2d4c6886410482be51/bench).

| Application | Imre | Codon | Imre wins |
| --- | ---: | ---: | ---: |
| Binary trees | 4,102 | 34,189 | 6/6 |
| Fannkuch | 16,092 | 28,256 | 6/6 |
| Float | 724.5 | 5,042 | 6/6 |
| Mandelbrot | 88,109 | 153,724 | 6/6 |
| N-body | 6,206 | 7,574 | 5/6 |
| Set partition | 31,652 | 32,536 | 3/6 |
| Spectral norm | 72.92 | 1,191 | 6/6 |
| Primes | 4,092 | 26,824 | 6/6 |
| TAQ, 10 million lines | 20,190 | 47,559 | 6/6 |
| Word count, 16 MiB prefix | 1,684 | 2,781 | 6/6 |
| Sum | 15.04 | 64.96 | 6/6 |

The [four-thread primes run](apps_omp.json) gave 3,080 ms for Imre and
16,869 ms for Codon. Imre led in all six rounds.

## How to check the measurements

Each application ran once per engine to warm up, then six times in
balanced order on Linux x86-64 with CPUs 0 through 3 available. Compilation
and reference generation happened outside timing. Wall time spans the
child process. Execution time comes from the program's own timer. Each
sample is a pair of nanosecond counts in that order.

The JSON reports retain the engine order, source adaptations, compiler
and binary hashes, input lengths, output hashes and every timed sample.
Build paths have been shortened to filenames and the successful build
logs omitted. The score is unchanged by this normalization.

From the root of this repository, run the following command to recompute
the medians, count wins and test sensitivity to removing one paired round.

```sh
dir=benchmarks/codon_native/results/2026-12-31
python3.14 benchmarks/codon_native/score.py "$dir/apps.json" "$dir/apps_omp.json" \
    --csv /tmp/imre-codon-applications.csv
```

## How to repeat the run

Use the Imre commit above, CPython 3.14.5, Clang 18.1.8 and the Codon CI
executable for [`e0cf82cc`](https://github.com/exaloop/codon/commit/e0cf82cc62ac48e70a458a2d4c6886410482be51).
The recorded Imre compiler and jemalloc runtime came from
[the same Linux build](https://github.com/sharifhsn/imre/actions/runs/52909898955).
Set `IMRE`, `RUNTIME`, `CODON` and `CHECKOUT` to absolute paths for the
compiler, archive, Codon executable and Codon source checkout. Follow the
[input instructions](../../ARCHITECTURE.md#inputs-and-adapted-commands)
to prepare `TAQ` and `WORDS`. Use a new output directory outside both
checkouts. The harness verifies source revisions and caches CPython
reference outputs by interpreter, arguments, source and input digest.

```bash
work=$(mktemp -d)
python3.14 -m pip install --target "$work/site" --only-binary :all: --no-deps numpy==2.4.6
common=(--compiler "$IMRE" --runtime "$RUNTIME" --clang clang-18
        --codon "$CODON" --checkout "$CHECKOUT" --samples 6
        --oracles "$work/oracles" --word-source "$WORDS" --taq-source "$TAQ")
taskset -c 0-3 python3.14 benchmarks/codon_applications.py "${common[@]}" \
    --numpy-site "$work/site" --output "$work/apps"
taskset -c 0-3 python3.14 benchmarks/codon_applications.py "${common[@]}" \
    --only primes --omp-threads 4 --output "$work/apps_omp"
cp "$work/apps/results.json" "$work/apps.json"
cp "$work/apps_omp/results.json" "$work/apps_omp.json"
python3.14 benchmarks/codon_native/score.py "$work/apps.json" "$work/apps_omp.json"
```

Check the build statuses as well as the score. The harness records
failed builds even if the validated rows are all faster.
