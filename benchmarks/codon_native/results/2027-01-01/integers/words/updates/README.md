# Integer updates in Go

Imre [8ac521aa0](https://github.com/sharifhsn/imre/commit/8ac521aa023720541bd7f70db22e513a4536e718)
keeps an isolated wrapping add, subtract or multiply in the existing tagged
representation if neither operand is already a raw word. The slow edge
uses both operands' low 64 bits. It also covers a result that fits i64
but exceeds the range of an immediate. Chained operations continue to
pass untagged words. The default Python policy is unchanged.

Follow the [reproduction instructions](../../README.md#reproduction)
at this revision with `--case go --rounds 12`. See [tool hashes](tools.json),
[ordered samples](go/samples.json) and [counts and hashes](go/summary.json).
Every executable printed `3162`. CPython took 17.96 s in a single reference
run and used 14,720 KiB. Native times are medians. Peak RSS comes from a
separate run. The Codon instruction sample uses a separate portable build
that Callgrind can read. Only the regular Codon build contributes timing
samples. File sizes exclude external libraries.

| Policy | Wall ms | RSS KiB | File bytes | Callgrind instructions |
| --- | ---: | ---: | ---: | ---: |
| Imre default | 2,182.35 | 5,528 | 5,303,984 | 12,496,383,428 |
| Imre wrap64 | 2,361.65 | 5,572 | 5,261,576 | 12,595,837,815 |
| Codon | 1,576.10 | 8,628 | 62,856 | — |
| Codon portable | — | 8,604 | 58,760 | 4,495,460,828 |

Wrapping won only 3 of 12 pairs against default Imre. The median paired
wall ratio was 1.108. This is still a timing loss to both comparators.

Compared with the [previous wrapping profile](../go/summary.json), the
program executed 264,360,037 fewer instructions (2.06%). Self counts
include inlined operations in each physical method.

| Method | Previous | Current | Previous `sar` | Current `sar` |
| --- | ---: | ---: | ---: | ---: |
| `Board.move` | 1,510,897,925 | 1,475,581,955 | 15,180,539 | 0 |
| `Board.useful` | 2,591,312,003 | 2,415,384,143 | 55,122,881 | 20,248,644 |

Both current Imre builds still recorded 1,310,565 calls to `_rjem_malloc`,
6,931,126 list retains, 4,215,766 union retains and 48,600 calls to
`imre_int_retain`. These are calls to those symbols. Inline operations
and other allocation entry points are outside those counts. Avoiding
conversions addresses just one part of the gap.
