# Measuring signed fields initialized after construction

On the Go workload, keeping later assignments in raw integer fields and
using raw array indices cut 98,044,476 guest instructions (0.84%) from
the previous wrap64 build. The new build still lost every timed round
to Codon. CPython 3.14.5 and all native builds printed `3162`.

## Where the work changed

| Policy | Instructions | Board.useful | Board.move | ZobristHash.update | Bytes | Peak KiB |
|---|---:|---:|---:|---:|---:|---:|
| [Python integers](default.json) | 11,682,719,654 | 2,313,490,378 | 1,398,568,775 | 466,814,307 | 5,301,224 | 5,596 |
| [Previous wrap64](before.json) | 11,715,298,471 | 2,210,691,865 | 1,457,552,518 | 466,814,307 | 5,261,496 | 5,364 |
| [Fields alone](without_borrow.json) | 12,153,319,746 | 2,229,894,775 | 1,405,353,539 | 541,211,185 | 5,262,256 | 5,736 |
| [With effect analysis](tagged_index.json) | 11,697,698,058 | 2,143,882,784 | 1,379,803,747 | 581,820,474 | 5,261,880 | 5,292 |
| [Final wrap64](after.json) | 11,617,253,995 | 2,143,882,784 | 1,379,803,747 | 504,012,746 | 5,261,816 | 5,600 |
| [Codon portable trace](../bounds/codon.json) | 4,495,456,232 | — | — | — | 62,856 | 8,600 |

Each method column is exclusive work in its surviving native symbol,
including inlined code. The intermediate builds isolate two problems.

* Separating presence from the raw value made an existing effect check
  miss a read-only index. The list access then needed 6,766,002 extra
  retains and as many extra releases. Recognizing both representations
  restored borrowing of the list. A raw word itself still cannot be
  borrowed as a tagged handle.
* The index still went through a tagged temporary. Using the raw signed
  index in a stable view removed 77,807,728 instructions in the hash
  update alone. Negative indices and out-of-bounds exceptions retain
  Python behavior. This method still costs 8.0% more than before.

Both final policies recorded 1,310,561 calls to `_rjem_malloc`, 6,694,925
list retains, 6,791,825 list releases, 158,969 record releases, 4,215,766
union retains and 2,989,344 union releases. Counts cover visible calls
at the traced allocator and runtime boundaries. The separate presence
flag costs a slot per converted field. Each RSS value is a single
process reading. Executable sizes exclude shared libraries.

## Matched timing

[All 48 samples](samples.json) use a balanced order on CPU 4 after a
discarded warmup. The CPython reference ran once in 16.041 s. The timed
Codon build uses native CPU features. All timed binary digests match
the corresponding native entries in the linked JSON.

| Index | Executable | Median process | Median inner | New wrap64 wins | Median paired ratio of new wrap64 to row |
|---:|---|---:|---:|---:|---:|
| 0 | Default | 2.300 s | 2.295 s | 4/12 | 1.038 |
| 1 | Previous wrap64 | 2.692 s | 2.676 s | 9/12 | 0.885 |
| 2 | New wrap64 | 2.443 s | 2.438 s | — | — |
| 3 | Codon 0.20.9 | 1.381 s | 1.343 s | 0/12 | 1.686 |

The virtual CPU recorded up to 2.18 seconds of steal during a single
launch. Default also lost 12/12 to Codon (paired ratio 1.628). This
batch gives no timing advantage for switching from default to wrap64.

## Reproduce

Use the [Go setup](../bounds/README.md), [runtime digest](../reductions/before/tools.json)
and [four-way command](../recursive/README.md#replay). Use Clang 18.1.8 and the
same jemalloc runtime across Imre builds. Build the previous wrap64 case
at [dd3096387](https://github.com/sharifhsn/imre/commit/dd3096387a17205906b90b73a835d21225f4c74f)
and both current policies at [e041e7b74](https://github.com/sharifhsn/imre/commit/e041e7b74d2fc53c92aca140591d366abc3d9e4a).
The two current rebuilds reproduced the profiled LLVM and machine
`.text` sections byte for byte. The JSON files include both digests.
Use Callgrind 3.24.0 with instruction and jump collection. Verify the
symbols via `functions.tsv` before collecting `fn_38`, `fn_21` and `fn_16`
in the table's method order.

For the diagnostic rows only, start from the current revision. Restore
`llvm/operations/word_frames.rs` and the integer-view subscript hunk
in `llvm.rs` from the parent. This keeps the effect analysis with
tagged indices. For the fields-only configuration restore the remaining
`llvm.rs` changes from the parent as well. All paths are relative to
`crates/imre-compiler/src`. These were development builds, with concurrent
frontend work. Their individual profiles are included to distinguish
the missed borrow from the index conversion.
