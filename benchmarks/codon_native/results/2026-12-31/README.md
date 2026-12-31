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

## Follow-up runs

Each row below is a separate run pinned to one logical CPU on a shared
Linux host. Compare the two executables within a row. The system load
varied enough that the absolute times between rows cannot isolate the
effect of a compiler change. The JSON links contain the full commit IDs,
compiler artifacts, source hashes, build results, order and raw samples.

| Application and Imre commit | Median Imre wall | Median Codon wall | Paired wins | CPU |
| --- | ---: | ---: | ---: | ---: |
| [Set partition, 5c3a56a1](set_partition-5c3a56a1/apps.json) | 100.533 s | 137.502 s | 19/24 | 1 |
| [Go, 6f41b5f9](go-6f41b5f9/apps.json) | 15.191 s | 5.242 s | 0/6 | 3 |
| [Go, c40bc6b1](go-c40bc6b1/apps.json) | 43.433 s | 12.696 s | 0/6 | 3 |
| [Go, ad5fa5dc](go-ad5fa5dc/apps.json) | 37.557 s | 13.097 s | 0/12 | 1 |
| [Go, 389053a9](go-389053a9/apps.json) | 24.383 s | 10.029 s | 0/12 | 1 |
| [Go, c7cdda91](go-c7cdda91/apps.json) | 27.317 s | 11.272 s | 0/12 | 1 |

For set partition, the longer run used the prepared binaries and a
resumable log. The driver called the harness's `run` function with
argument `15` and checked every output against CPython's `58443593`.
It ran both warmups, then alternated starting engines on each round.
The published report combines the original build metadata and all 48
timed observations. Its two source hashes identify the build report and
the timing log. Dropping any one paired round leaves a wall-time ratio
of at least 1.343 in Imre's favor.

Imre now builds Go from the adapted Python source. Both binaries returned
CPython's move sum of `3162`. Codon used its native implementation, which
is faster in every measured pair. The additional attempt to compile the
Python source with Codon failed on the `neighbours` attribute. The reports
retain this failure. The original 13-application run above is unchanged.

The last three runs also recorded the time reported by each application.
At `c7cdda91` the execution medians were 27.241 s and 11.114 s. Codon
remains faster. On that build the compiler hoists the stable list data
pointer and length in the inner neighbour loop.

To audit a row, run `python3.14 benchmarks/codon_native/score.py` on its
linked JSON file. The scorer reports slower rows and missing variants.
To repeat a row, use its revision and matching compiler and runtime, with
the other paths defined as above. Select the matching input, CPU and
sample count. The standard harness can run the entire sample sequence
without a separate timing log.

```bash
case_name=set_partition
cpu=1
samples=24
# For Go set case_name=go and use the CPU and sample count from its row.
work=$(mktemp -d)
taskset -c "$cpu" python3.14 benchmarks/codon_applications.py \
    --compiler "$IMRE" --runtime "$RUNTIME" --clang clang-18 \
    --codon "$CODON" --checkout "$CHECKOUT" --samples "$samples" \
    --oracles "$work/oracles" --only "$case_name" --output "$work/apps"
cp "$work/apps/results.json" "$work/apps.json"
python3.14 benchmarks/codon_native/score.py "$work/apps.json"
```

## Checking the Go trace

A matching sum can hide different moves. The [trace driver](../../go_trace.py)
adds observations to the Python input after each move and at the end of
each simulation. It samples five seeds, including two nonempty openings,
and records the next random draw after each search. On `c7cdda91` the
sanitized Imre executable matched CPython 3.14 on all 109,845 rows.
The trace is untimed and independent of the benchmark's scored output.

Run the Go command above first. Use the driver from this report's
checkout, the compiler for the recorded revision, and its non-jemalloc
runtime archive in `SYSTEM_RUNTIME`. The driver verifies the application
source, generated program and CPython trace against their recorded hashes.

```bash
trace=benchmarks/codon_native/go_trace.py
python3.14 "$trace" generate "$work/apps/go/python.py" "$work/trace.py"
python3.14 -IB "$work/trace.py" > "$work/python.out"
"$IMRE" build --no-cache --opt-level 3 --sanitize --clang clang-18 \
  --runtime "$SYSTEM_RUNTIME" "$work/trace.py" -o "$work/trace"
ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 "$work/trace" > "$work/native.out"
python3.14 "$trace" verify "$work/python.out" "$work/native.out"
```
