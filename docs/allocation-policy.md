# Choosing allocation policy from escape analysis

**Architectural goal.** Select storage at each allocation site from verified
lifetimes, aliases and observable Python behavior. Keep the current one-word
owner ABI wherever a value crosses a native boundary. A site that lacks a
proof uses the ordinary owning implementation. This is a design for future
specialization. The Rust toolchain migration keeps the current policy.

## Existing mechanisms and limits

* [Shared](../crates/imre-runtime/src/shared.rs) holds a pointer to payload,
  strong count and weak observer state. The payload begins at offset zero.
  `SlotAlloc` is zero-sized. It preserves the extra alignment needed for
  low-bit tags and reports the exact requested size. Up to 64 empty,
  layout-compatible slots can be retained per thread **after** the final
  weak release. No live Python value is reused.
* [Integer row storage](../crates/imre-runtime/src/objects/sequences/rows.rs)
  can retain at most two empty sequence handles on the owning thread.
  Only a unique, weak-free list of integer lists qualifies, with capacity
  at most 32 rows. Each occurrence of a row releases its independent
  reference in reverse order, including repeated aliases. A nested list
  join can reuse that empty capacity. Mock histories, other element types
  and larger buffers take the ordinary destruction path. Reentrant access
  and thread teardown bypass the cache.
* [RecordBatch](../crates/imre-runtime/src/objects/records.rs) decodes some
  fixed records into stable, independently released slots in a shared block
  of 64 words. Survivors keep the block alive. There is no bulk assumption
  that a decoder's output dies with the decoder. Wide and traced records
  bypass this path.
* [Generated record allocation](../crates/imre-compiler/src/llvm.rs) has a
  safe point for statically traced fields. [Trial deletion](../crates/imre-runtime/src/objects/records/cycles.rs)
  treats lists and mappings as vertices and protects external roots. A
  pointer to a traced record cannot silently move out of the registry.
* [Operation contracts](../crates/imre-compiler/src/contracts.rs) distinguish
  owner preservation from list storage and error behavior. [ExceptionEffects](../crates/imre-compiler/src/effects.rs)
  summarizes escaping errors. None of those facts by itself proves that a
  particular reference dies before a scope exits.

## First pass and safety conditions

Analyze checked, specialized IR before LLVM partitioning. Assign each
allocation a site, layout, possible aliases and a set of observable uses.
Carry aliases through assignments, phi-like joins, captures, aggregates,
optional and union views, mutation, exceptions, returns and forwarding.
Model projections and stores as edges. A fresh list that acquires a local
record and then escapes also carries that record out of the scope.

Summarize parameter capture, return aliases, mutation, publication,
reentrancy, retained error state, suspension and thread transfer separately
for every reachable call target. Join all targets at an indirect call.
Solve recursion and loops conservatively, widening to ordinary storage
when a finite lifetime proof cannot be established. Revalidate facts after
rewrites and invalidate dependent callers on a changed target, layout or
effect. Keep ordinary heap effects and allocation failure ordering in the
IR irrespective of storage. Replacing a policy cannot justify eliminating
a write, changing a Python callback or moving a check across a side effect.

| Candidate | Evidence needed at the site | First exclusion |
|---|---|---|
| Scalar replacement or elimination | All logical fields and uses known. Identity and allocation effects unobservable. Reads, writes and drops preserved. | An escaping alias, address observation or observable allocation failure |
| Stable stack slot | All uses bounded by a frame, no path retains the address, drop order and partial initialization verified, bounded stack size | Recursion without a budget, generator suspension, weak reference or foreign call |
| Region owned by a bounded operation | Every value and borrower dies before the region owner on all normal and exceptional exits. Destruction remains individually ordered. | Reentrant publication, persistent views, loop-carried references or delayed cleanup |
| Typed slab or exact size class | Layout, alignment, provenance, thread ownership and matching release proved. Slots cannot be recycled until all strong and weak obligations end. | Ambiguous deallocator, live observer, unbounded retention or untracked address reuse |
| Escaping reference-counted storage | Existing owner, alias and release rules, with selective cycle tracing for supported strong components | Unsupported ownership or cycles still fail checking |

These choices are independent of whether the site stores a class, tuple,
container, temporary buffer or callback frame. Multiple valid policies
need a measured cost comparison. Include initialization, destruction,
retained bytes, code size and the cost of any guards.

### Identity and lifetime barriers

Before changing storage, account for `is`, `id`, identity-based hashing,
weak dictionaries and callbacks, resurrection, finalization, descriptors,
mutation via aliases, tracebacks, handler locals and `finally`. A callback
or Python-visible operation can publish a partially initialized receiver.
An exception or closure can retain a value past the last syntactic use.
Unknown FFI, threads, asynchronous suspension, escaping iterators and
open call targets require ordinary storage. If ordinary storage cannot
represent a Python behavior, keep the diagnostic. A dead strong count
alone never authorizes recycling a weakly observed allocation.

### Rust implementation boundary

Choose a typed backend once in generated code or a monomorphized helper.
A zero-sized policy or a statically known release function needs no extra
word on each value. For a region, keep authority in the bounded owner and
pass it to specialized operations explicitly. An address requiring a
runtime policy must keep a verifiable release route. Do not attach an
allocator pointer to every owner or steal pointer bits from existing tags.

A region implementing Rust's `Allocator` must keep allocations valid through
moves and permitted clones of the allocator. Respect fitting layouts,
reported sizes, alignment, growth, shrinking and failure guarantees.
Reset only after every outstanding allocation has been released and
borrows have ended. Prefer an API that ties temporary views to a lexical
lifetime when this proof cannot be expressed through owned boxes. Never
invalidate a live owner at a convenient iteration boundary. Destructors
still run on partial initialization, exceptions and early exits.

## Ranked experiment after package acceptance

1. Finish the unchanged Click and Black native execution and differential
   gates first. Retain the pinned tokenize suite. Initially add only a
   report of eligible sites and rejection reasons on the real clients and
   [diagnostic report](../benchmarks/diagnostic_report/README.md).
2. Choose one frequent, proved nonescaping temporary on an actual parse or
   format path. Compare the unchanged owning path, one static alternative
   and a forced-escape variant. Keep a second, independent package path
   out of tuning. No backend selection by source name or package.
3. Compare byte output, checksums, effects and lifecycle against CPython
   before timing. Include alias publication through a container, roots
   held by children and callbacks, weak observers, mixed cycle densities,
   allocation refusal, throwing and partially initialized paths. Check
   optimized and unoptimized code, sanitizers and repeat-run memory growth.
4. Run isolated, balanced, repeated measurements against the exact prior
   compiler and runtime. Record per-site allocations and releases, peak
   and retained bytes, collector visits, wall and CPU distributions,
   native code size, compile cost and profiles. Keep the existing baseline
   immutable. Retain the simpler implementation if the measured improvement
   is inconclusive or semantic coverage regresses.
