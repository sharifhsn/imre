# Diagnostic report baseline

A fresh process rendering **102,400 rows with all parent links** took
**1.158 s at native O3**, 1.348 s at O0 and 1.446 s under CPython
3.14.5 at the median. O3 finished first against CPython in 19 of 24
paired rounds. Its median peak RSS was 17.16 MiB versus 25.98 MiB.
The result applies to this workload, import graph and host.

[Reproduction and controls](README.md) · [Measurement tables](TABLES.md) ·
[Raw evidence](evidence/) · [Source and toolchain](evidence/provenance.json)

![Report timing and cycle cost](report.svg)

## Correctness comes first

The verified wheel and the compiled subset of Click 8.5.1 yielded
identical results in 12 Python reference combinations. All 24 execution
configurations passed before timing. The 10,352,070-byte input has
SHA-256 `4e23b1aa79ae83a73bdb0e797a4e7e49954bafbfba46438bfeeaafa970382518`.
The 11,354,053-byte report has SHA-256
`476fd87e01ce10396a23938db0d9e7e442c7fdb6d3969c8914c99b6f823d2fa0`.
The six fields printed were `3200 102400 7 3891459 17007309 0`.
An independent pass checked every row, title content, team counts and
retained aggregate, including 25,600 masked rows and 63,999 non-ASCII
rows. No executable had a dynamic dependency on libpython.

The benchmark uses genuine isolated Click components. Both timed
engines import the same source subset. Full Click and Black remain
separate, unfinished acceptance gates.

After frame exit CPython had 0, 26,400 and 105,600 cyclic Batch and
Finding objects with automatic GC disabled. Explicit collection cleared
all three populations. In a separate instrumented O3 executable the
weak dictionary saw all 105,600 marked records per run. In order of
increasing density, periodic trials removed 0, 19,569 and 92,466 keys.
Final collection removed 0, 6,831 and 13,134. Counts remaining were zero.
Each linked external sample stayed usable while rooted. This includes
28 children, 28 lists and 28 indexes linked at 25%, and 111 of each
linked at 100%. [Lifetime evidence](evidence/lifecycle.csv)

All six O0 cases passed with AddressSanitizer and leak detection off.
Generated code was instrumented and the Rust archive was a normal
release build. Enabling LeakSanitizer separately caused a fatal ptrace
error after producing the correct output. That probe gives no leak
verdict. [ASan](evidence/asan.json) · [Leak probe](evidence/leak.json)

## Fresh processes

Each row uses 24 observations after an excluded warmup. Times in this
table are seconds. RSS is the median of Linux per-process peaks in MiB.
The tracked graph at 0% still admits cycles in its type.

| Graph | Linked | Engine | Wall median | Wall p95 | CPU median | CPU p95 | Peak RSS |
|---|---:|---|---:|---:|---:|---:|---:|
| Tracked | 0% | CPython | 1.437 | 1.827 | 1.409 | 1.744 | 24.63 |
| Tracked | 0% | O3 | 0.865 | 1.638 | 0.863 | 1.484 | 9.90 |
| Tracked | 25% | CPython | 1.276 | 2.027 | 1.254 | 1.869 | 25.04 |
| Tracked | 25% | O3 | 0.925 | 1.544 | 0.916 | 1.454 | 11.89 |
| Tracked | 100% | CPython | 1.446 | 2.446 | 1.419 | 2.354 | 25.98 |
| Tracked | 100% | O0 | 1.348 | 1.813 | 1.274 | 1.725 | 17.25 |
| Tracked | 100% | O3 | 1.158 | 1.809 | 1.149 | 1.684 | 17.16 |
| Control | 100% | Prior O3 | 0.927 | 1.249 | 0.895 | 1.162 | 9.80 |
| Control | 100% | Current O3 | 0.883 | 1.628 | 0.879 | 1.622 | 9.88 |

The current revision is `30a57041`. The prior compiler `ec238654`
rejects the tracked type even at runtime density zero. Its acyclic
control changes the optional parent type and points to the descriptor
allocated by both programs. The compiler revision comparison therefore
uses the same control source. The O3 collector symbol is absent from
both controls and present in the tracked executable.

The median within-round O3 tracked minus control wall differences were
+61 ms at 0%, −26 ms at 25% and **+290 ms at 100%**. The last estimate
has a descriptive resampling interval of +166 to +388 ms and adds
7.28 MiB of paired peak RSS. Subtracting the within-round 0% difference
gives +238 ms at 100%, with a much wider interval of −9 to +351 ms.
Different retention, one extra control lookup per link, graph traversal
and drop timing all contribute. These comparisons do not isolate
collector execution by themselves.

All 576 measured runs are included. The median absolute deviation from
each configuration's wall median was 14.1%. Involuntary context switches
and normalized wall times had rank correlation 0.741. The revision-only
O3 effects on the control changed sign across densities (−142, +125
and −17 ms). The full-density resampling interval spans −123 to +102 ms.
Avoid generalizing the direction of small differences on this host.
[Process samples](evidence/runs.csv)

## Five reports per process

A second series kept the input, outputs, binaries and CPU fixed. Each
process rendered 512,000 rows across five reports. The driver checked
all five summaries and the last file, including during warmup. Two
balanced blocks of 12 rounds measured 1,440 reports after 60 warmup
reports. The following medians and p95s are seconds per report.
RSS is the process peak. This series covers O3 and CPython.

| Linked | O3 wall median / p95 | CPython wall median / p95 | Rounds O3 faster |
|---|---:|---:|---:|
| 0% | 0.973 / 1.221 | 1.325 / 1.550 | 23/24 |
| 25% | 1.040 / 1.245 | 1.331 / 1.826 | 24/24 |
| 100% | 1.222 / 1.710 | 1.445 / 1.863 | 18/24 |

At full linkage, O3 used 1.191 / 1.641 CPU seconds and 19.08 MiB
median peak RSS. CPython used 1.424 / 1.784 CPU seconds and 34.21 MiB.
The paired median time difference was −200 ms (round bootstrap interval
−314 to −69). The ratio of medians in the two blocks was 0.927 and
0.795. Noise and variation across time remain substantial.

Against the same revision's acyclic control the paired median O3 delta
was +3 ms at zero links, +148 ms at 25% and +329 ms at full linkage.
Subtracting each round's zero-link delta first gives +104 ms (+19 to
+158) at 25% and +280 ms (+176 to +388) at 100%. The latter came with
+295 ms of CPU and +8.91 MiB of peak RSS. This includes real back edges,
retention and reclamation. Current versus prior acyclic control medians
were −12, −1 and +3 ms. All three intervals include zero. The longer
runs corroborate substantial costs at high density, while the
unlinked tracking cost remains uncertain.
[Repeated samples](evidence/repeated.csv) · [Tables](TABLES.md)

## What cycle collection costs

Separate O3 links count linker-visible allocation requests. Times cover
collector calls that allocated, including releases they triggered.
They miss registration, fast checks and other work outside those calls.
All rows use medians of three instrumented runs, excluded from timing.

| Linked | Entries | Allocating calls | Their CPU ms | Their process CPU share | Collector requests | Collector MiB requested |
|---|---:|---:|---:|---:|---:|---:|
| 0% | 105,601 | 5 | 3.25 | 0.46% | 142 | 2.04 |
| 25% | 105,601 | 19 | 50.56 | 7.01% | 809 | 18.78 |
| 100% | 105,601 | 48 | 313.40 | 29.91% | 2,175 | 85.34 |

At 100% linkage the observed collector CPU range was 231–404 ms.
Across the whole run the two controls each made 2,616,124 requests for
288.9 MiB. The tracked form made 2,705,631 requests for 378.2 MiB.
Bytes requested include allocator resizes and differ from resident or
live bytes. [Raw counters](evidence/counters.csv)

## Optimized profiles

GNU gprofng 2.44 sampled each exact O3 timing binary for 40 reports.
On the fully linked graph, the largest exclusive shares were
`imre_record_collect_cycles` (11.99%), an unresolved libc site (5.78%),
`Graph::edge` (5.35%), another libc site (4.71%),
`TextMemory::write` (4.28%) and regex forward DFA search (3.43%).
The collector's inclusive share was 28.48%. The separate counters
also put collection near three tenths of CPU at this density.
Inclusive frames overlap.

The current untracked control was led by text-memory writes and a libc
site (4.97% each), then regex forward search (3.93%) and regex matching
(3.66%). With tracking and zero links, the top sites were libc (5.30%),
regex search slots (4.55%) and munmap (4.04%). Regex forward search led
the prior control (7.28%). The reported 997 µs interval yielded only
about 316–467 ticks per experiment. The profiler credited 0.315–0.466 s
against 31.63–46.81 s of process-tree CPU. Use coarse rankings only.
[Profile metadata](evidence/profiles.json) ·
[Linked profile](evidence/profile-tracked-100-new-O3.txt) ·
[Zero-link profile](evidence/profile-tracked-0-new-O3.txt) ·
[Current control](evidence/profile-control-100-new-O3.txt) ·
[Prior control](evidence/profile-control-100-old-O3.txt)

### Instruction counts

Valgrind Callgrind 3.24.0 counted one report per O3 executable and
density. The earlier and current 100% control took 4.542 and 4.547
billion guest instructions. The tracked workload took 4.599, 4.705
and 5.074 billion at 0%, 25% and 100% linkage. Within those totals,
cycle collection accounted for 11.85, 143.41 and 596.86 million
instructions including callees (0.26%, 3.05%, 11.76%).

The fully linked run spent 1.287 billion instructions inside regex
replacement including its callees (25.37%). Text-memory writes
accounted for 337.15 million exclusive instructions (6.64%). Reverse
and forward regex DFA searches accounted for 239.23 and 224.15 million
exclusive instructions. The graph's edge routine executed 66.08
million itself and 177.80 million including callees. Inclusive costs
overlap, and instruction counts do not weight allocation, memory
latency or kernel time. Use CPU measurements for the time fraction.
[Callgrind table](evidence/callgrind.csv) ·
[Linked ranking](evidence/callgrind-tracked-100-new-O3-1.txt)

## Sustained memory

Each of 15 configurations rendered 16 reports in one process. The
driver verified each file and summary before allowing the next pass,
for 240 checks covering 24,576,000 input rows. At 100% linkage, native
O3 ended at 13.33 MiB of RSS on every pass from 5 through 16. Its
high-water mark reached 19.72 MiB on pass 9. CPython ended at 36.78 MiB
on pass 16 and peaked at 37.76 MiB. The median of the last four readings
minus the first four was +0.75 MiB for O3 and +5.13 MiB for CPython.

O3 at 25% ended at 15.73 MiB (+1.24 MiB by the same measure), and at
zero links it ended at 10.28 MiB (+0.00 MiB). Post-pass RSS varies with
allocator retention and when trials occur. It need not increase in
density order. These observations cover this finite run only.
[Memory readings](evidence/memory.csv)

### Memcheck findings

All six report runs under Memcheck returned the configured error
status 40, with one 64-byte **possible** loss in one block and no
definite or indirect losses. Each showed 132,109 bytes still reachable
in four blocks. This held across both control revisions and all three
tracked densities. The full-link three-report run made 8,108,696
allocations and 8,108,691 frees for 1,178,218,599 cumulative requested
bytes, with the same exit counts as a single pass.

A separate native program containing only `pass` reproduced the possible
loss on both revisions. Each had 1,029 bytes still reachable. All eight
traces lead from `imre_stdio_start` to the current Rust thread handle
through a `OnceLock<ThreadId>` in
[signals.rs](../../crates/imre-runtime/src/signals.rs#L222-L227).
No suppression was used. The finding is reproducible without records
or cycles. This leaves a startup finding to investigate and gives no
general leak-freedom guarantee.
[Counts](evidence/memcheck.csv) ·
[Three reports](evidence/memcheck-tracked-100-new-O3-3.txt) ·
[Current startup](evidence/startup-new-O3.txt) ·
[Prior startup](evidence/startup-old-O3.txt)

## Build cost and scope

The tracked O3 no-cache build took a median 9.465 s and 9.458 CPU s.
Its ELF file was 7,142,616 bytes with 5,526,127 text bytes. O0 took
8.080 s and 7.974 CPU s and retained debug information (73,278,304
file bytes, 5,606,755 text bytes). Each configuration had three builds.
These figures include the dev-profile Imre compiler, Clang and linking.
Both use release runtimes. Rust bootstrap is excluded.
[Build trials](evidence/builds.csv) · [Binaries](evidence/build.json)

Debian 13, Linux 6.18.64, x86-64 AMD EPYC 9V74, glibc 2.41, nine
visible logical CPUs, affinity pinned to CPU 2. No dedicated-host or
fixed-frequency guarantee. Rust and Cargo 1.100.1, Clang 18.1.8.
The workload measures process startup through teardown and page-cache
file I/O. It provides no estimate for storage durability or end-to-end
Black or Click CLI performance.
