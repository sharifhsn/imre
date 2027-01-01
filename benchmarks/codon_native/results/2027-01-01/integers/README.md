# Integer policy baseline before widening the scope of wrap64

Imre [d4eab2658](https://github.com/sharifhsn/imre/commit/d4eab2658dc19b56963de5f62f99fd15b7036095)
on Linux x86-64, 1 January 2027. At this revision only native binary integer
addition, subtraction and multiplication (including augmented stores) wrap.
Literals, division, shifts, conversions and storage still use Python integers.
These diagnostic cases are separate from the [Python-semantics results](../README.md).

The [inline literal measurements](literals/README.md) cover a later
Python-semantics optimization. They compare a targeted loop with the
same change applied to the Go benchmark.

## Results

Median elapsed milliseconds for 12 interleaved process launches on one CPU
after a warm-up. The last column gives the median paired ratio of wrap time
to default time. Values below one favor wrapping. CPython ran once as the
oracle under GNU time, which rounds to hundredths of a second.

| Case | Output | CPython ms | Default ms | Wrap64 ms | Codon ms | Wrap wins | Paired ratio |
|---|---|---:|---:|---:|---:|---:|---:|
| Primes 5000 | 669 | 470 | 8.63 | 51.30 | 34.89 | 0/12 | 6.139 |
| Fannkuch 9 | 30 | 2610 | 45.89 | 280.39 | 82.48 | 0/12 | 6.013 |
| Set partition 12 | 220958 | 260 | 57.73 | 159.37 | 65.89 | 0/12 | 2.802 |
| Go | 3162 | 12980 | 2064.68 | 2305.99 | 1272.51 | 2/12 | 1.114 |

Callgrind counts for one complete process each. Both Imre traces use the
timed binaries. For Codon, the instruction trace uses a separate portable
x86-64 build because Valgrind 3.24 cannot decode every native vector
instruction. Use this column to locate differences, never to infer a
hardware instruction ratio for the timed Codon program.

| Case | Default instructions | Wrap64 instructions | Portable Codon instructions | Default malloc calls | Wrap64 malloc calls |
|---|---:|---:|---:|---:|---:|
| Primes | 77,384,665 | 625,627,593 | 200,792,446 | 35 | 35 |
| Fannkuch | 440,078,418 | 3,075,830,107 | 282,585,334 | 39 | 362,919 |
| Set partition | 411,436,341 | 1,343,191,322 | 393,747,641 | 315,694 | 1,448,202 |
| Go | 12,457,545,598 | 12,869,977,503 | 4,495,449,375 | 1,310,565 | 1,310,565 |

The allocation column counts calls observed at `_rjem_malloc`. Inlined
operations and other allocator entry points are separate. The profiles
report reference-count helper calls and allocator entry points by name.
Nested layers such as Codon's `seq_alloc` and GC allocation can overlap.

| Peak RSS (KiB) | CPython | Default | Wrap64 | Codon |
|---|---:|---:|---:|---:|
| Primes | 6784 | 3000 | 3100 | 7252 |
| Fannkuch | 7040 | 3236 | 3184 | 7256 |
| Set partition | 7040 | 3428 | 3500 | 7920 |
| Go | 14592 | 5644 | 5676 | 8628 |

RSS comes from separate, uninstrumented launches. The Go executables
occupy 5,296,864, 5,300,368 and 62,856 bytes respectively for default,
wrap64 and Codon. Codon loads shared runtime libraries. Deployment size
requires those files as well. Each case's `summary.json` records file sizes,
source and executable hashes, static calls, observed calls, instructions,
wall and CPU time, and peak RSS. The corresponding `samples.json` includes
all measured durations, order, scheduler observations and output digests.
Shared CPU frequency and scheduling can affect wall samples.

## What the traces establish

* Fannkuch's guarded worker `int_reduce_0` accounts for 433,018,396
  instructions in the default build. The wrapped build loses the worker.
  Its main function and `imre_list_borrow` account for 2.23 billion
  instructions together. One extra allocation per permutation would
  account for the observed increase of 362,880.
* Primes loses the short circuit for a terminal test of a count against
  zero. A wrapping increment can return to zero. A bounded trip count
  or a runtime guard is necessary to recover that optimization safely.
* Set partition switches from row insertion to materializing and joining
  subsequences. Over a million more allocator entries are visible. The
  index arithmetic and the store itself need separate proofs.
* The Go program executes 48,600 integer retains and 48,601 releases in
  **each** mode. Both also execute 6,931,126 list retains, 6,791,825 list
  releases, 4,215,766 union retains and 2,989,344 union releases.
  Solving scalar arithmetic alone will leave substantial ownership work.
* In [Go's machine-code summary](go/summary.json), physical addresses
  in the exact executable attribute 2,346,530,598 → 2,525,432,009
  instructions to `Board.useful` and 1,434,907,257 → 1,564,081,124 to
  `Board.move`. Together these account for 74.7% of the whole-program
  increase. The wrapped IR has 43 static calls to `low_word` and 42 to
  `wrap_word`. Both methods have zero executed direct calls to
  `imre_int_*`, `low_word` or `wrap_word` after optimization. The costs
  include inlined tests, data movement and arithmetic. Counting calls
  in unoptimized IR would overstate the evidence for big-integer work.

## Reproduction

Use the [integer measurement command](../../../../PROFILING.md#comparing-integer-policies).
The hardware, CPython 3.14.5, Codon 0.20.9 at `e0cf82cc`, Clang 18.1.8
and runtime configuration follow the [application comparison](../README.md).
Use the edit-profile compiler to emit optimized native code with the
distribution runtime and jemalloc. The harness checks every output before
accepting it. The three smaller cases use the upstream runner's serial
Python source for all engines. Go uses Codon's corresponding typed variant.
All payloads matched exactly. No overflowed result earns a speedup.
