# Signed-word operations and range cursors

Imre [f76655099](https://github.com/sharifhsn/imre/commit/f76655099ca01e0b0ae208d1f0189abdaf4d0155)
adds native chains of signed arithmetic, guarded shifts and division,
integer construction and raw range cursors. See the
[semantics and limitations](../../../../../../docs/subset.md#optional-wrapping-arithmetic).
Numbers below describe this revision, except for the explicitly marked
scan repeat. These are diagnostic inputs, including set partition at 12.
Only default results belong in the Python-compatible comparison.

The later [Go field and call-depth study](bounds/README.md) compares the
default compiler before and after proving some integer layouts automatically.
It includes a same-revision wrap64 profile and raw timing samples.

## Paired results

Median process times in milliseconds for 12 interleaved launches on CPU 0
after warm-up. A win means wrapping beat default in that round. The ratio
is the median of the paired ratios. The single CPython reference process
in each summary provides an output and memory check.

| Case | Default | Wrap64 | Codon | Wrap wins | Ratio |
|---|---:|---:|---:|---:|---:|
| [Primes 5000](primes/samples.json) | 11.14 | 6.63 | 43.14 | 12/12 | 0.652 |
| [Fannkuch 9](fannkuch/samples.json) | 47.07 | 85.91 | 90.57 | 0/12 | 1.837 |
| [Set partition 12](set_partition/samples.json) | 65.61 | 68.10 | 76.34 | 6/12 | 1.007 |
| [Go](go/samples.json) | 2536.71 | 2720.94 | 1431.79 | 2/12 | 1.078 |

| Case | Default instructions | Wrap64 instructions | Portable Codon instructions | Imre malloc calls in either mode |
|---|---:|---:|---:|---:|
| [Primes](primes/summary.json) | 77,384,632 | 46,257,978 | 200,790,981 | 35 |
| [Fannkuch](fannkuch/summary.json) | 440,073,739 | 453,903,249 | 282,581,695 | 39 |
| [Set partition](set_partition/summary.json) | 414,852,989 | 415,751,738 | 393,735,293 | 315,694 |
| [Go](go/summary.json) | 12,495,764,380 | 12,860,197,852 | 4,495,476,019 | 1,310,565 |

Callgrind counts dynamic guest instructions. The Codon trace uses a
portable build, separate from the timed binary. The last column counts
calls to `_rjem_malloc` at one allocator layer. The linked summaries also
include per-helper retain/release counts, executable sizes, process RSS,
static IR calls, source hashes and opcode counts for the two hottest Go
methods. A static call may disappear after inlining.

## What changed

* Primes uses 40.2% fewer instructions under wrapping. A raw range induction
  variable can feed a direct signed remainder test without constructing
  a Python integer for each intermediate. Allocation counts did not change.
* Fannkuch lost the disjoint scan optimization. The guarded worker still
  ran, but a differently labelled addition prevented the inner loop from
  carrying its pivot in a register. The [fix](https://github.com/sharifhsn/imre/commit/c878847241c50d382e2038eb4b384650dfe2e31a)
  reuses the proof that a bounded number of signed 32-bit increments from
  a signed 63-bit starting value fits in a word. A regression test compares
  the two generated workers. The [12-pair repeat](scans/fannkuch/samples.json)
  gave 57.86, 55.36 and 98.34 ms respectively, 5/12 wrap wins and a paired
  ratio of 1.014. The [instruction counts](scans/fannkuch/summary.json)
  converged to 440,078,438 and 440,078,188. Timing varies across batches.
* Go still trails Codon. Of 364,433,472 extra instructions under wrapping,
  244,781,405 are in `Board.useful` and 75,990,668 in `Board.move`.
  The two methods execute 55,122,881 and 15,180,539 arithmetic right shifts
  respectively in the wrapping build. Neither executes that opcode in
  default mode. Inlined word conversion is a candidate for elimination.
  Both modes still execute 6,931,126 list retains and 48,600 integer retains.
  Improving integer arithmetic alone cannot remove those calls.

Reproduce with the [baseline procedure](../README.md#reproduction) at
the linked revisions. Use `--rounds 12` and add `--case fannkuch` for the
second run. Compare the [first](tools.json) and [repeat](scans/tools.json)
tool hashes. All native outputs matched the CPython reference.

The [isolated update experiment](updates/README.md) measures conversion
costs in Go again after specializing operations with two tagged inputs.

The [signed-word call comparison](calls/README.md) retests this build
at both primes input sizes with matching executable and output hashes.

The [recursive traversal comparison](recursive/README.md) follows raw
record keys into a graph walk and isolates a missed optimization. The
[list sum experiments](reductions/README.md) measure ordinary and wide
integer reductions independently.

The [late field and subscript experiment](presence/README.md) compares
both policies on Go and isolates a lost list borrow in an intermediate build.
