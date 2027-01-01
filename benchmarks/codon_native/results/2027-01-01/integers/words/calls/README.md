# Signed-word calls in primes

The [new compiler](https://github.com/sharifhsn/imre/commit/d62768860f8a566e3df1e50d58264cd4503db8a3)
keeps signed words across direct calls in closed scalar call graphs under
`-C int-overflow=wrap64`. The published callback entry retains Imre's normal
calling convention. The [older build](../README.md) already used word
arithmetic inside suitable expressions.

## One serial Python source, input 5000

All three native programs printed the CPython result `669`. The
[36-round sample](primes/samples.json) uses balanced order on CPU 0. Times
are process medians in milliseconds. RSS is a separate single process
measurement in KiB. [Instruction counts](primes/summary.json) include
startup. Codon's instruction sample requires a separate portable build.

| Policy | Wall | Execution | Peak RSS | Executable bytes | Callgrind instructions |
| --- | ---: | ---: | ---: | ---: | ---: |
| Imre default | 8.822 | 6.091 | 3052 | 5,111,840 | 77,384,632 |
| Imre wrap64 | 5.526 | 3.146 | 3200 | 5,068,296 | 25,707,431 |
| Codon release | 35.026 | 26.207 | 7148 | 112,544 | — |
| Codon portable | — | — | 7240 | 96,160 | 200,791,461 |

The CPython reference took 0.55 s with peak RSS 6784 KiB. Codon requires
separate libraries. Executable size alone omits deployment dependencies.
Wrapping beat default in 34 of 36 wall samples, with median paired ratio
0.647. Only the default row has Python integer semantics.

The physical `main` symbol includes the inlined primality test. The two
Imre builds each executed 1,563,868 unsigned divisions there. The number
of arithmetic right shifts dropped from 3,132,734 to one, moves from
14,153,156 to 3,164,090 and tests from 10,986,092 to 3,149,081. Each
profile recorded 35 calls to `_rjem_malloc` and two to `_rjem_realloc`.
This input primarily tests integer manipulation, with little opportunity
to reduce allocation.

## Did the change speed up the previous build?

The wrapped instruction total fell from [46,257,978](../primes/summary.json)
to 25,707,431, a 44.4% reduction. Repeating the *same policy* across builds
shows no clear wall-time improvement. Both still perform expensive division.
These are medians of paired new/old ratios, so smaller is better.

| Input | Policy | Pairs | New wall wins | Wall ratio | Execution ratio |
| --- | --- | ---: | ---: | ---: | ---: |
| 5000 | [default](primes/default-pairs.json) | 60 | 27 | 1.005 | 1.040 |
| 5000 | [wrap64](primes/wrap64-pairs.json) | 60 | 31 | 0.998 | 0.943 |
| 100000 | [default](primes/default-full.json) | 6 | 2 | 1.034 | 1.035 |
| 100000 | [wrap64](primes/wrap64-full.json) | 6 | 3 | 1.022 | 1.028 |

The full input printed `9592` and matched the saved CPython output hash.
New default took a median 1.957 s versus Codon's 11.102 s in that batch.
New wrap64 took 1.259 s versus Codon's 13.669 s in its separate batch.
The difference between the two Codon medians illustrates host variability.
Codon compiled the serial Python program here. The application scoreboard
uses its independently optimized variant and is a separate comparison.

## Reproduction

Follow the [integer procedure](../../README.md#reproduction) at both
revisions with `--case primes` and save the two output directories.
Use `--rounds 36` for the new sample. The
[comparison script](../../../../../../compare_saved_integer.py) verifies
the retained executables and workload identities before running. From
the Imre root with `OLD` and `NEW` pointing to the two output directories,
run the following commands on an available isolated CPU.

```sh
for mode in default wrap64
do
    taskset -c 0 python3 benchmarks/compare_saved_integer.py "$OLD/primes" "$NEW/primes" \
        --mode "$mode" --rounds 60 > "$mode-pairs.json"
    taskset -c 0 python3 benchmarks/compare_saved_integer.py "$OLD/primes" "$NEW/primes" \
        --mode "$mode" --rounds 6 --codon \
        --reference benchmarks/codon_native/results/2027-01-01/all/apps_one.json > "$mode-full.json"
done
```
