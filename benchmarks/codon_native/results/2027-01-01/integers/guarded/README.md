# Guarded integer fast paths

Measured on 1 January 2027 with [Imre 4b097c241](https://github.com/sharifhsn/imre/commit/4b097c241d5892c13cb51554b2871092b04974d6).
At this checkpoint only integer addition, subtraction and multiplication
wrap. The optimizer can remove wrapping where the result fits, and a
guarded loop can check the preconditions once. The slow path still wraps.

All 12 interleaved rounds per case matched CPython byte for byte. The
shared host was especially noisy during the short runs. Compare policies
within each round. The medians below do not establish a speedup over the
[earlier run](../README.md) or a change in the application standings.

| Case | Default ms | Wrap64 ms | Codon ms | Wrap wins over default | Median paired wrap/default |
|---|---:|---:|---:|---:|---:|
| [Primes 5000](primes/samples.json) | 20.14 | 17.70 | 59.64 | 9/12 | 0.919 |
| [Fannkuch 9](fannkuch/samples.json) | 389.37 | 471.38 | 508.24 | 2/12 | 1.579 |
| [Set partition 12](set_partition/samples.json) | 221.48 | 185.06 | 199.72 | 7/12 | 0.847 |
| [Go](go/samples.json) | 2233.91 | 2351.05 | 1367.64 | 3/12 | 1.058 |

Callgrind gives a clearer signal. The large regressions in the three
smaller cases have gone. Fannkuch still executes 3.14% more instructions
under wrap64, but the extra 362,880 allocator calls have disappeared.

| Case | Previous wrap64 instructions | Default now | Wrap64 now | Observed malloc calls in each mode now |
|---|---:|---:|---:|---:|
| [Primes](primes/summary.json) | 625,627,593 | 77,384,681 | 77,461,689 | 35 |
| [Fannkuch](fannkuch/summary.json) | 3,075,830,107 | 440,078,406 | 453,908,052 | 39 |
| [Set partition](set_partition/summary.json) | 1,343,191,322 | 411,436,329 | 412,025,947 | 315,694 |
| [Go](go/summary.json) | 12,869,977,503 | 12,456,542,201 | 12,762,456,839 | 1,310,565 |

Go still executes 305,914,638 extra instructions in wrap64. Of those,
178,901,411 come from `Board.useful` and 70,607,373 from `Board.move`
in the linked images. Both modes execute 48,600 integer, 6,931,126 list
and 4,215,766 union retain helper calls. Changing the arithmetic has not
changed this ownership profile. Prioritize representations across method
and container boundaries, then repeat the physical method analysis.

Reproduce with the [same procedure and tools](../README.md#reproduction)
at the revision above. The summaries include separate RSS measurements,
binary sizes, reference counts by helper, source hashes and the portable
Codon instruction traces. The Go summaries additionally contain executed
opcodes and call targets by physical method. The [tool hashes](tools.json)
identify the executables used.
