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
| [Go, 9cd1c4d3](go-9cd1c4d3/apps.json) | 25.621 s | 9.965 s | 0/12 | 1 |
| [Go, 0c1569ab](go-0c1569ab/apps.json) | 25.945 s | 11.723 s | 0/12 | 1 |
| [Go, 36ce2a81](go-36ce2a81/apps.json) | 15.670 s | 7.918 s | 0/12 | 2 |
| [Go, 756a3d08](go-756a3d08/apps.json) | 11.435 s | 5.851 s | 0/12 | 2 |
| [Go, 3dfd01df](go-3dfd01df/apps.json) | 16.588 s | 7.552 s | 0/12 | 1 |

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

The last eight runs also recorded the time reported by each application.
At `c7cdda91` the execution medians were 27.241 s and 11.114 s. Codon
remains faster. On that build the compiler hoists the stable list data
pointer and length in the inner neighbour loop. After reducing the record
size, execution medians at `9cd1c4d3` were 25.574 s and 9.859 s. Restoring
read-only list access for guarded integer fields at `0c1569ab` gave
25.837 s and 11.564 s.

The next three execution medians were 15.620 s vs 7.813 s at
`36ce2a81`, 11.389 s vs 5.759 s at `756a3d08` and 16.533 s vs 7.458 s
at `3dfd01df`. These runs include changes to integer range analysis,
ownership transfers on field updates and the inline XOR path. Each row
uses a fresh paired baseline. System load varied, so these runs alone
cannot attribute a speedup to a specific change. Even the closest of
these pairs of wall medians leaves Imre taking 1.95 times as long.
The benchmark remains open.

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
and records the next random draw after each search. On `c7cdda91`, `9cd1c4d3` and
`0c1569ab` the sanitized Imre executable matched CPython 3.14 on all 109,845 rows.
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

## Checking every Chaos pixel

At [`0c1569ab`](https://github.com/sharifhsn/imre/commit/0c1569abd2d51f22bd43cd73eef2d48addad367f),
Imre matched CPython 3.14.5 on every pixel of the 2,048 by 2,048 P6
image after one million iterations with seed 1234. Both the optimized
harness build and an AddressSanitizer build of the original Python file
produced the same bytes. Codon's prepared native source differed on
1,083,171 of 4,194,304 pixels. **Chaos is unscored.** The
[pixel counts and file digests](chaos-0c1569ab.json) include both Imre
builds. Comparing only the number of black pixels would hide errors in
their positions.

The [upstream preparation](https://github.com/exaloop/codon/blob/e0cf82cc/bench/refresh.py#L675)
changes two timer calls in Python. It also requests Latin-1 output for
the native Codon program. Running the original `.codon` file directly
gave a 22,890,191-byte UTF-8 file in three trials. Its decoded channel
values match the prepared program. Only the prepared file is a valid
12,582,929-byte P6 image. Codon 0.20.9 declined the original `.py`
file at line 46 on `__mul__`.

| Source | SHA-256 |
| --- | --- |
| Upstream Python | `d412da468d8d41c5d6b3429028de85270c0482c382086ab622944dfd198497f0` |
| Prepared Python | `d05ad4efbbbccd082f7049ec6f2715703a46ea8d027dc90c9dda5330b72e626b` |
| Upstream Codon | `e04a995d988704a5b84eb24c8b65cb630e11f6015b08d35d0b34530e58e0168a` |
| Prepared Codon | `1704e4ead30e430840aa3aebe542e22d7bead1d79d6800a32ef58a06017b8c09` |

Use the [matching Imre build](https://github.com/sharifhsn/imre/actions/runs/52982010179)
and the paths above. The comparator validates the P6 header, byte length,
channel values and reference digest. It emits the report before exiting
with status 1 on a mismatch. A successful reproduction of this particular
run therefore needs both status 1 and an exact report match.

```bash
work=$(mktemp -d)
python3.14 benchmarks/codon_applications.py --only chaos --build-only \
  --compiler "$IMRE" --runtime "$RUNTIME" --clang clang-18 \
  --checkout "$CHECKOUT" --codon "$CODON" --output "$work/apps"
app="$work/apps/chaos"
src="$CHECKOUT/bench/codon/chaos.py"
sha256sum "$src" "$app/python.py" "$CHECKOUT/bench/codon/chaos.codon" "$app/codon.codon"
python3.14 -IB "$app/python.py" "$work/reference.ppm"
"$app/imre" "$work/imre.ppm"
"$app/codon" "$work/codon.ppm"
"$IMRE" build --no-cache --opt-level 3 --sanitize --clang clang-18 \
    --runtime "$SYSTEM_RUNTIME" "$src" -o "$work/upstream"
ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 "$work/upstream" "$work/upstream.ppm"
dir=benchmarks/codon_native
status=0
python3.14 -IB "$dir/chaos_pixels.py" --cpython "$work/reference.ppm" \
    --imre "$work/imre.ppm" --codon "$work/codon.ppm" \
    --imre-upstream "$work/upstream.ppm" > "$work/pixels.json" || status=$?
test "$status" -eq 1 && cmp "$work/pixels.json" "$dir/results/2026-12-31/chaos-0c1569ab.json"
```
