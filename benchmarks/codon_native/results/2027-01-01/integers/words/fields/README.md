# Where native integer storage helps

These are signed 64-bit experiments. The [application comparison](../../../README.md)
continues to use Python integer semantics. In particular, the private list
probe is a storage experiment and adds no wins to that comparison.

## Record fields in Go

Each run printed `3162`. The same runtime archive and Go sources were used
throughout. All three Imre builds use `-O3 -C int-overflow=wrap64`.
Static sizes count machine instructions, not bytes. Dynamic counts are
Callgrind guest instructions attributed to the physical symbol, including
code inlined into it.

| Compiler | Whole run | ZobristHash.update | Board.useful | Board.move | Executable bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| [Before](go/before.json) | 12,464,019,227 | 690,093,400 | 2,383,232,903 | 1,475,581,955 | 5,260,832 |
| [Signed fields](go/summary.json) | 12,282,706,040 | 466,814,307 | 2,446,559,614 | 1,480,910,567 | 5,260,576 |
| [Also keep private snapshots untagged](go/after.json) | 12,233,896,911 | 466,814,307 | 2,397,146,738 | 1,480,910,567 | 5,260,064 |

The [before](go/before-opcodes.json) and [after](go/after-opcodes.json)
disassemblies show 235 to 142 static instructions in `ZobristHash.update`,
1,250 to 1,220 in `Board.useful` and 1,516 to 1,505 in `Board.move`.
The signed field representation saves 32% of the first method's
instructions. Materializing an old value for an augmented assignment
can lose part of the benefit elsewhere. Keeping private copies in their
source representation recovers most of the added work in `Board.useful`.
That method still costs more than before. The combined reduction is 1.85%
across the program. Static LLVM calls to `low_word` fell from 32 to 29,
and calls to `wrap_word` went from 13 to 15 and back to 13.

All three profiles recorded 1,310,565 calls to `_rjem_malloc`, 372,077
to `_rjem_realloc`, 6,931,126 list retains, 6,791,825 list releases,
4,215,766 union retains, 2,989,344 union releases, 48,600 integer retains
and 48,601 integer releases. These entry counts exclude inlined operations.
The result gives no evidence of a reduction in allocation or in those
ownership calls.

The [fields-only comparison](go/paired-fields.json) won 6 of 14 pairs
against the previous build with a median wall ratio of 1.053. The
[combined change](go/paired-snapshots.json) won 10 of 16 against the
same control with a median ratio of 0.923. Both runs showed substantial
variation. These samples do not establish a stable wall-time advantage.

The [12-round three-way run](go/samples.json) used the middle revision.
The CPython 3.14.5 reference took 22.91 s and peaked at 14,720 KiB.
RSS comes from separate invocations. File sizes exclude shared libraries.
Codon uses its regular native build for timing and a portable build
for instruction counting.

| Policy | Median wall ms | Peak KiB | File bytes | Instructions |
| --- | ---: | ---: | ---: | ---: |
| Default Imre | 3,666.34 | 5,768 | 5,302,840 | 12,377,782,835 |
| Imre wrap64 | 3,486.10 | 5,644 | 5,260,576 | 12,282,706,040 |
| Codon | 2,215.83 | 8,600 | 62,856 | — |
| Codon portable | — | 8,600 | 58,760 | 4,495,456,232 |

Despite the lower individual median, wrapping beat default in just 5 of 12
pairs and the median paired ratio was 1.170. Both policies still trail Codon.

## Private list storage

The [probe](../../../../../../kernels/private_words.py) runs a million
updates to an eight-element history. All engines printed `87310`. The
values fit both integer contracts. The compiler can see every use and
knows no alias escapes. Indexing, assignment and augmented assignment
operate on a local array without allocating a container or owning its
elements. The bounds error branch keeps Python evaluation order.

| Build | Instructions | Peak KiB | File bytes | Calls to `_rjem_malloc` |
| --- | ---: | ---: | ---: | ---: |
| [Prior wrapping](private_words/before-summary.json) | 196,496,646 | 3,192 | 5,063,184 | 34 |
| [New wrapping](private_words/after-summary.json) | 18,494,266 | 3,084 | 5,048,520 | 32 |
| New default | 67,496,918 | 3,240 | 5,104,344 | 34 |
| Codon portable | 28,408,728 | 7,068 | 28,512 | — |

The [before](private_words/before-opcodes.json) and
[after](private_words/after-opcodes.json) disassemblies have 431 and
154 static instructions in `main`, respectively. The old profile includes
29 million instructions in `set_int_item_checked` and 24 million each
in `imre_list_get` and `imre_list_set_index`. None of these paths appears
in the new loop. Neither build recorded out-of-line integer retains or
releases in this workload.

The [48-round interleaved repeat](private_words/paired.json) used the same
CPU for both saved binaries and Codon. The new build beat the old one in
47 pairs by both metrics. Its median paired wall ratio was 0.252, and its
median paired inner ratio was 0.100. Median wall times were 38.72 ms before,
9.81 ms after and 21.09 ms for Codon. Median inner times were 28.64 ms,
3.16 ms and 1.94 ms. Codon's loop was faster even though it took longer to
launch and finish. Startup and host load make these short measurements
especially variable. The [before](private_words/before-samples.json) and
[after](private_words/after-samples.json) independent sessions used different
CPUs and should only be used for within-session comparisons.

## Reproduction

Use the [profile recipe](../../README.md#reproduction) with the current
scripts, `--rounds 12`, and an independent output directory for each build.
For Go use `--case go` and the [tool versions and hashes](go/tools.json).
Build compilers at [19f4427e8](https://github.com/sharifhsn/imre/commit/19f4427e8f4798de22c05461b52b183d22d25c52),
[a93ddad1b](https://github.com/sharifhsn/imre/commit/a93ddad1b015518a49ffa44f1b43e17d528e4c84)
and [e84961883](https://github.com/sharifhsn/imre/commit/e84961883e41b516d4fa3c38a9d0bdeed9f68352).
Use the middle revision's runtime in all three, including the control.
The later revision also includes an unrelated import-selection change.
For `--case private_words` compare e84961883 with
[974c680a8](https://github.com/sharifhsn/imre/commit/974c680a82a2ba3ca44a30b521c65f9a35393060)
using the same runtime. The timed build predates removal of an unused
test-only Rust import. Check [before](private_words/before-tools.json)
and [after](private_words/after-tools.json) hashes.

```bash
taskset -c 2 python3.14 -B benchmarks/compare_saved_integer.py \
  "$BEFORE/go" "$FIELDS/go" --rounds 14 --mode wrap64
taskset -c 2 python3.14 -B benchmarks/compare_saved_integer.py \
  "$BEFORE/go" "$AFTER/go" --rounds 16 --mode wrap64
taskset -c 4 python3.14 -B benchmarks/compare_saved_integer.py \
  "$OLD/private_words" "$NEW/private_words" --rounds 48 --mode wrap64 --codon
```

Each repeat checks the workload metadata, executable digests and result.
The first two comparisons reuse just the corresponding wrapping outputs
and the CPython result from the middle revision.
