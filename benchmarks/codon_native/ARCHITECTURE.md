# Codon comparison and optimization boundaries

This comparison starts at [sharifhsn/imre 05a96670e](https://github.com/sharifhsn/imre/commit/05a96670e0196e991796d8d4875af19989efab2f)
and [exaloop/codon e0cf82cc](https://github.com/exaloop/codon/commit/e0cf82cc62ac48e70a458a2d4c6886410482be51).
The Codon Linux x86-64 compiler came from [CI run 51663161497](https://github.com/exaloop/codon/actions/runs/51663161497),
artifact 17801181526. The downloaded ZIP has SHA-256
`820f322cbe14a93dc7fa58419a9b1e53678969a30f2c0ba782f1c5ef48066037`.
The CLI prints 0.20.9 for both this build and the release four commits earlier.
Use the hashes in `build.py` to distinguish them.

## What transfers

* **Resolve alignment after conversion.** [Codon #893](https://github.com/exaloop/codon/commit/e0cf82cc)
  fixes the default padding direction for strings. Imre uses the existing
  formatter for the scalar `format` built-in and for a nested width or
  precision in a literal `str.format` template. Evaluate every argument
  once in call order and share the
  numbering state across the outer and nested fields. The converted
  value determines default alignment. The differential test checks
  Unicode widths, repeated positions, unused arguments and missing
  fields. A second level of nesting stays outside the supported subset.
* **Exploit order without changing ties.** Imre sorts immutable scalar
  keys through a permutation. A bounded insertion pass handles short
  inversions in linear time. If the swap allowance runs out, restore
  the original index prefix and use the general sort. In both directions
  equal keys keep their encounter order. Pairs of signed 32-bit integers
  can share an unsigned comparison after flipping both sign bits. One
  larger field keeps the full tuple comparison for the whole input.
* **Retain structured operations until their consumers are known.**
  Codon's [pass manager](https://github.com/exaloop/codon/blob/e0cf82cc/codon/cir/transform/manager.cpp)
  schedules dictionary arithmetic, list concatenation, generator consumers
  and enumeration before lowering imperative loops. Imre already fuses
  dictionary arithmetic and several producers. Keep the same counted loop
  for a direct local range as for a range call. Load the immutable fields
  before executing the body. A runtime step of +1 can enter the existing
  affine reduction, while negative and wide strides keep scalar control.
  Explicit iterator objects still need their own state.
* **Use proof at the point of consumption.** Codon's
  [generator optimizations](https://github.com/exaloop/codon/blob/e0cf82cc/codon/cir/transform/pythonic/generator.cpp)
  use the consumer to decide which values must be computed. Imre can end
  a terminal count as soon as a zero comparison is decided. The proof
  needs an initially zero counter, one update of fixed nonzero sign,
  a pure total test, no loop else, and no later observation of the index.
  A future zero divisor or callback invalidates the proof.
* **Give LLVM fixed-width work only where the result permits it.**
  [Codon #865](https://github.com/exaloop/codon/commit/30152fba) uses an
  LLVM lookup table for factorials through 20. Imre already has a table
  for proven inputs. Check a dynamic integer's tag and unsigned bound
  before indexing it. Keep the checked runtime for negative and large
  values. Likewise, masked arithmetic permits wrapping intermediates.
  For a contiguous low mask and a constant affine recurrence, exponentiation
  by squaring applies all remaining steps in at most 63 iterations.
  Publish both the result and the final index before resuming. Sparse masks, index-dependent updates
  and nonlinear maps cannot use that formula.
* **Keep a bit operation in registers when all loads agree.** For an
  integer local, `x & -x` isolates the lowest set bit. The compiler can
  combine it with an addition or subtraction of that bit from the same
  integer. Clear the representation tag before the bit operation. The
  even result can then update a tagged base directly. Check for a boxed
  input, the most negative immediate and an overflowing update. Those
  cases use the ordinary arbitrary-precision operations. Repeated calls,
  global reads and assignments inside the expression cannot share a load.
* **Distinguish storage escape from mutation.**
  [Escape analysis](https://github.com/exaloop/codon/commit/01840deb),
  [allocation removal](https://github.com/exaloop/codon/commit/963ddb3b)
  and [hoisting](https://github.com/exaloop/codon/commit/4be3bbf9)
  inform the lifetime proof. Returning a fresh integer list at the end
  of a function cannot invalidate previous accesses. A scalar indexed
  addition can reuse its buffer. Two parallel reads followed by the
  inverse two writes can exchange owners directly after checking both
  indices. Never cache element values across an aliasing mutation.
* **Break inference cycles with concrete evidence.** Codon's
  [flow-sensitive checking](https://github.com/exaloop/codon/commit/2c7198e8)
  and [dictionary layout work](https://github.com/exaloop/codon/commit/32c57c32)
  illustrate the value of retaining context. For the first assignment
  into an empty dictionary, the value of a self-referential get can
  depend on the dictionary's own inferred type. The default and delta
  can provide an integer layout hint. All writes still need normal
  type checks. A dictionary with dynamic keys retains its ordered layout.

### Ordered floating-point extrema

[Codon's builtins](https://github.com/exaloop/codon/blob/e0cf82cc/stdlib/internal/builtin.codon)
distinguish fixed operands from an iterator. For a floating-point pair,
the direction of the comparison also matters. For example, `a <= b`
and `b < a` can both be false when either value is NaN. CPython updates
the running minimum only if the next value is strictly smaller. It keeps
the first signed zero on a tie, ignores a later NaN and retains an initial
NaN.

Imre evaluates positional arguments once in order, then emits an ordered
comparison and a select per additional operand. The float operation has a
separate type contract from integer extrema. Iterable reductions reuse
the existing pull loop and empty-input behavior. The
[differential fixture](../../tests/fixtures/iterator_pipelines/float_extrema.py)
checks pairs and triples, argument side effects, exceptions and a default
that mutates its input.

## Specialization and diagnostics

[Codon #892](https://github.com/exaloop/codon/commit/2c7198e8)
records the cost of individual CIR transformations and analyses. In Imre,
the same name now identifies a transformation, its IR checkpoint and its
timing row. With `IMRE_STAGES` set to an existing directory, a fresh
optimized compilation appends tab-separated name, transform nanoseconds
and checkpoint nanoseconds to `passes.tsv`. The last column includes
verification when enabled. Use a fresh directory and disable the build
cache to inspect a single run. No pass takes clock samples by default.

[Codon #877](https://github.com/exaloop/codon/commit/63088962) assigns
stable names during LLVM emission. Imre uses separate numbering in each
compilation unit to support incremental builds. With profiling enabled,
`functions.tsv` pairs the exact LLVM symbol with its module, Python
qualified name and first source line, including decorators. Compare the
source columns across builds. Specialized copies share a source location
with their original. Synthetic helpers without a source definition are
omitted. The map uses the same AST traversal as the overload registry
but keeps separate storage so enabling profiling cannot register types.

```sh
mkdir -p benchmarks/local/stages
IMRE_STAGES=benchmarks/local/stages target/release/imre build \
  --no-cache --opt-level 3 benchmarks/kernels/workload.py -o benchmarks/local/kernels
sort -k2nr -t "$(printf '\t')" benchmarks/local/stages/passes.tsv
```

[Codon's capture fix](https://github.com/exaloop/codon/commit/f2e65832)
illustrates why generated temporaries need the same treatment as named
locals. Imre tracks slot writes through nested suites, eager expression
scopes, iterator targets and cleanup. The numeric loop pass requires a
fresh definition before each read of mutable scratch, no dependency on
the outer index or carried state, and no write to the saved values in
the remainder of the loop. It runs the original prefix on first entry.
A zero-trip loop still performs no work. Calls through a parameter
require a closed, nonempty set of pure targets. The scalar consumer
retains its original evaluation order and floating-point rounding.

The same rule permits [read-only scalar queries](../../crates/imre-compiler/src/reductions/repeated/queries.rs)
inside conditional branches. Both arms of a dispatch must store the
same result slot. Follow all calls and allow reads of fixed scalar
fields through a list. Reject changes to the list or its elements,
including those made by an alias. A strict zip can short-circuit or
raise on the first call. The first iteration still performs that call
before the result is reused. The pass also checks that no other thread
can change an input between iterations.

One useful consumer is a conditional integer counter. After a read-only
query, a private boolean may select a different nonnegative increment
in each arm. On a trip where the leading guard is false, the only writes
are to the integer accumulator and the range slots. Neither boolean can
change. LLVM emission passes the chosen constant to the existing checked
affine reduction. It keeps one scalar trip to publish the final target,
polls for interrupts between chunks and resumes scalar execution before
an integer would overflow its immediate representation. A true guard, a
boxed total or a stride other than one takes the original loop. This
also applies to simple conditional counts without a leading query.

Generator steps can retain a `try/finally` region after the front end
elides the frame markers. The pass accepts a cleanup containing only
`None` and no handler. A user-visible cleanup still runs on every step.
The [record case](../../tests/fixtures/primitives/invariant_record.py)
uses the same field-store proof as LLVM emission. A constructor can
only store one argument per field. Each field must be a number, boolean
or an optional of those types. The caller may read the fields and update
its own checksum. Mutating a result or publishing it on each trip
disqualifies the loop.

Bound methods carry an implicit argument. The proof checks each receiver
layout and all the methods that can reach a call site. Tuple results
qualify when unpacking releases the tuple and keeps only scalar fields.
The guard stays within the original exception region. A failure exits
before the guard can record success. The [unpacking fixture](../../tests/fixtures/primitives/invariant_unpack.py)
checks both zero iterations and a callback that raises on the second row.

[Codon's expected-type changes](https://github.com/exaloop/codon/commit/455eecaa)
inform two front-end decisions. A callback can use the checked layouts
of sibling arguments when its immediate consumer forwards them. A fresh
bucket in an empty dictionary can infer its element type from the
immediately following append. These hints feed ordinary checking. They
cannot override an annotation or make incompatible calls agree. A fresh
`None` binding can take its eventual layout when a literal positive range
always stores a replacement first and no observer can see the placeholder.

[Codon's late-realization fix](https://github.com/exaloop/codon/commit/e0dd24fd)
avoids repeating a whole-program translation for every pending entry.
For captured defaults, Imre collects the parameter and module binding
pairs once before inference. Each round needs to revisit only these
pairs to learn a new list layout. A signature with no captures adds no
checks to that step. The [side-effect analysis fix](https://github.com/exaloop/codon/commit/f9174b97)
also distinguishes a recursive observation from a finished result. The
repeated-query pass marks an active callee as unproved. It caches a
positive result only after checking all reachable calls.

[Codon's statistics library](https://github.com/exaloop/codon/commit/8c96ca63)
separates fast finite reductions from unusual numeric inputs. Imre
retains CPython's exact statistics contract. For small samples whose
values round-trip through a bounded binary fixed-point representation,
the sums and sums of squares fit in native integers. The square root uses
the same round-to-odd step as the full rational path. A failed guard
restarts the original reduction. A single-argument moment over a forward
unit slice can borrow the storage after evaluating both bounds. Reversed
or strided slices keep the materialized sequence. Ordinary `sum` has a
different contract, including integer zero for empty inputs, compensated
floating addition and the transition out of a machine-integer prefix.

## Keeping proofs valid through lowering

[Codon's matching fix](https://github.com/exaloop/codon/commit/960e0435)
distinguishes two variables of the same type. Imre compares the actual
local slots of both the table and the key before combining a lookup and
store. The [histogram tests](../../tests/fixtures/primitives/inferred_counts.py)
pass distinct tables and then alias them, and include lookup keys that
agree with the first iteration but diverge on later ones.

Codon's [dictionary pass](https://github.com/exaloop/codon/blob/e0cf82cc/codon/cir/transform/pythonic/dict.cpp)
checks that lookup and store agree on the receiver and key. A second
opportunity arises when the lookup key itself is a concatenation. A short
pair of UTF-8 fragments fits in a temporary buffer. Imre compares the
actual bytes and allocates an owned key only on insertion. Large values,
boxed arithmetic and unsupported fragments use ordinary concatenation
and update. Evaluation of the two fragments remains in source order.

The same visible key may have multiple definitions after guarded range
specialization. Imre checks every definition against an adjacent update
in the same suite and accounts for all reads, including nested scopes.
The counts alone could hide a read after the loop. The
[regression fixture](../../tests/fixtures/primitives/inferred_counts.py)
includes this case, embedded NULs, Unicode and overflow.

When a whitespace split feeds only a dictionary update, the compiler
counts reads of the loop target across the function. A subscription
increment consumes one read and a lookup followed by a store consumes
two. If those account for every read, the runtime can skip allocating a
last token on a hit and transfer a miss directly to the dictionary. A
reader in an exception handler still requires the ordinary loop target.
Missing keys and large totals resume the scalar code at the first
uncommitted token.

For contiguous integer keys, the dictionary can fill the already reserved
prefix of an empty table in insertion order. Each item must store the
induction variable or a tagged integer literal. The runtime returns the
first uncommitted index. That lets the original loop handle capacity
limits, interrupts, the final visible target and the `else` suite.
Deletion leaves holes in this order. A replacement appends even when
the logical size stays constant. The initial reservation leaves one
unused slot per 32 anticipated keys for subsequent edits. At the largest
hint this increases the requested capacity from 32 to 33 MiB on x86-64.
No extra slots are initialized. A capacity hint is always optional.

Codon's [allocation hoister](https://github.com/exaloop/codon/commit/4be3bbf9)
and its [current implementation](https://github.com/exaloop/codon/blob/e0cf82cc/codon/cir/llvm/optimize.cpp)
consider loop exits and allocation lifetimes. For a private list of
floating-point records Imre can remove intermediate allocations altogether.
The [structural check](../../crates/imre-compiler/src/reductions/float_records.rs)
keeps a single producer until the compiler has inspected its consumer.
A sequential fill, independent maps and an ordered fold can share one
row of scalar fields and an accumulator. The first element seeds the fold.
Only the final record escapes.

The [worker](../../crates/imre-compiler/src/llvm/float_records.rs) accepts
only operations on local numeric state. It rejects calls with observable
effects, mutation of the second argument and reads of missing fields.
It preserves floating-point operation order inside each method. Failing a
domain check discards the private result and restarts the original program
at the fill. This matters when a later constructor fails before an earlier
element's map would divide by zero. Empty inputs retain the original
subscription error.

## List traversal and dictionary order

Codon's [list.copy](https://github.com/exaloop/codon/blob/e0cf82cc/stdlib/internal/types/collections/list.codon#L503-L504)
uses its existing shallow-copy operation. Imre lowers a zero-argument
call on a concrete list to the same snapshot as `copy.copy(items)`.
The receiver is evaluated once. The new outer storage owns references
to the original elements. A [differential test](../../tests/fixtures/primitives/list_copy.py)
mutates both lists and their shared contents. Shape inference preserves
known list nesting through a copy so a following pop removes one level.

Codon [lowers iteration after generator fusion](https://github.com/exaloop/codon/blob/e0cf82cc/codon/cir/transform/manager.cpp#L246-L257).
Imre shares a [traversal check](../../crates/imre-compiler/src/borrows/slices.rs)
between its slice and record transformations. A loop over a suffix can
read the original list at an offset if all aliases preserve the list's
storage. Updating fields of a contained record is compatible with this
proof. Appending to the list through a second parameter invalidates it.

[Codon's list accessors](https://github.com/exaloop/codon/blob/e0cf82cc/stdlib/internal/types/collections/list.codon#L166-L176)
normalize a negative index before checking bounds. Its [bounds check
pass](https://github.com/exaloop/codon/commit/f71b3c5b) uses data flow to
prove individual NumPy accesses safe. Imre still checks the current length
when it knows only that an index is nonnegative. The [integer list
runtime](../../crates/imre-runtime/src/lib.rs) builds exceptions off the
successful path. Assignment acquires the new value before it releases the
old one, including when the slot holds the only reference to a wide integer.

For a [stable integer buffer](../../crates/imre-compiler/src/llvm/int_buffers.rs),
an index such as `row + 3` can add the offset directly to the decoded
integer before normalizing a negative subscript. This keeps the length
check and avoids allocating an intermediate Python integer on success.
An eight-byte list has fewer than 2⁶⁰ elements. With an offset of at
most 2⁶¹ in magnitude, a heap integer of magnitude at least 2⁶² cannot
reach a valid slot. The error path computes the original Python sum so
it can distinguish a missing slot from an index too large for the
platform. [Larger displacements](../../tests/fixtures/primitives/index_offsets.py)
use arbitrary precision from the start because the terms can cancel.

[Codon's heap implementation](https://github.com/exaloop/codon/blob/e0cf82cc/stdlib/heapq.codon#L28-L50)
reloads list storage after comparisons that can call user code. For
[downward heap moves](../../crates/imre-compiler/src/llvm/operations/sift.rs),
Imre requires a stable view and primitive comparisons throughout.
The compiler checks the child formula, comparison direction and every
store, including copies in an optional parallel array. The two arrays
must have separate storage and both must cover the entire interval.

The [native loop](../../crates/imre-compiler/src/llvm/operations/int_sift_prefix.ll)
checks both children, the displaced key and any payload words before
committing either store. It selects the left child on ties and checks
for an interrupt at each level. After a move both cursor locals refer
to the selected child. On a break, a heap-sized integer or a failed
guard, the ordinary loop resumes at the first uncommitted iteration.
This preserves Python's order of exceptions and the final values of
the locals even if the loop has an `else` clause. The
[fixture](../../tests/fixtures/primitives/heap_moves.py) exercises
aliases, min and max heaps, short arrays and mid-loop fallback.

The [borrow analysis](../../crates/imre-compiler/src/borrows.rs) separately
tracks writes to integer lists and scalar dictionary entries. A scan can
borrow a flat row from the caller while updating a separate array of
counts. Its length and storage checks still run. If any reachable row
field can be the integer array, keep the ordinary element owners. The
[alias fixture](../../tests/fixtures/primitives/borrowed_rows.py) replaces
the only list owner of a large integer before consuming the old value.

For `rows[i][j] = value`, Python evaluates the value before selecting the
row. An exact integer index that cannot replace the row lets the emitter
borrow it until the store completes. For `+=`, the increment runs after
selection, so it must preserve the row too. The [indexed store tests](../../tests/fixtures/primitives/indexed_owners.py)
replace the last owner during each of these steps and check the surviving
aliases, large integers and out-of-range indices.

For a direct call returning a scalar, the [call emitter](../../crates/imre-compiler/src/llvm/callables.rs)
can borrow a local record's integer list until the call returns. The
callee and every function it calls must preserve the field. A separate
check looks at later arguments in source order, before keyword arguments
move into parameter order. Changing an element is allowed. The callee
still reads the current length and storage. The [call tests](../../tests/fixtures/primitives/call_fields.py)
replace a field before and after argument capture, pass an alias to a
helper that replaces the field, and raise errors during capture and use.

The [integer update pass](../../crates/imre-compiler/src/integer_updates.rs)
rewrites subtraction of an exact small integer literal as addition of its
negation. Both literals must fit the tagged range. This lets a decrement
use the same checked slot update, fixed-size loop or repeated scatter as
an increment. The [tests](../../tests/fixtures/primitives/indexed_add.py)
include the asymmetric lower bound and a call that pops the target
before the write.

In a fixed-size integer loop, one indexed bitwise update used to
prevent every list in the loop from reusing its storage. Addition,
subtraction, multiplication, AND, OR and XOR now share the proof that
evaluating the index and right-hand side cannot call user code or
resize the list. Check the target first, read the live word, and
transfer the result only after both operands succeed. A second
parameter can refer to the same list. The [tests](../../tests/fixtures/primitives/augmented_words.py)
cover shared words, negative and oversized indices, failed division
and a call that grows the target before a negative-index store.

A scalar loop can also follow a chain through a local bound to a record
field. The [view analysis](../../crates/imre-compiler/src/llvm/int_buffers.rs)
requires that the assignment precede the entire scalar region on every
path. The region must use a single list and keep its length fixed. The
[chain fixture](../../tests/fixtures/primitives/captured_links.py) updates
links in place, checks oversized indices and shrinks the same list through
an alias in a separate loop that must keep ordinary lookups.

A different pattern copies a prefix or suffix using a filter on the
index from `enumerate`. The [selection pass](../../crates/imre-compiler/src/list_specialization/selection.rs)
requires an empty destination, an exact comparison against a constant,
and no other observable index or item use. It produces a real slice.
Clearing or modifying either list afterwards must leave the other intact.
The test fixture exercises a live final loop target and negative cutoffs.

For ordered text keys the [runtime](../../crates/imre-runtime/src/objects/mappings/labels.rs)
can prove a whole dictionary follows one spelling rule. A short byte
prefix and minimum decimal width must describe every inserted ordinal.
A consecutive run can start anywhere. Subtract its first ordinal to get
the slot. The first gap can introduce a table of positions if the range
is dense enough. A large outlier or failed reservation discards this
optional index. Reads and overwrites check prefix, padding and every
digit, followed by a live-slot check. No extra key reference survives.
Holes and value changes preserve the proof. A different spelling,
compaction or a reorder discards it. The hash index stays up to date
for all mutations.

## Repeated numeric sweeps

[Codon's default-argument change](https://github.com/exaloop/codon/commit/56050d05)
and [global initialization fix](https://github.com/exaloop/codon/commit/d8f88f9c)
illustrate why the declaration and each invocation must refer to one
object. An unannotated parameter in a plain module function can capture
a list from a preceding assignment. The checker verifies the reaching
binding, rejects rebinding and waits for the initializer's layout. Each
inference round resolves its own module slot. An explicit argument still
overrides the captured list, including after mutations through aliases.

[Codon's integer conversion](https://github.com/exaloop/codon/blob/e0cf82cc/stdlib/internal/types/float.codon#L86-L88)
uses a machine instruction. Its [mixed numeric operators](https://github.com/exaloop/codon/commit/56c00d36)
also specialize on the operand types. Imre's [float runtime](../../crates/imre-runtime/src/floats.rs)
truncates finite doubles directly when the result fits a tagged integer.
For mixed comparisons it compares a tagged integer to the truncated double
and uses the fractional sign to break ties. This preserves differences of
one above 2⁵³. Wide conversions and comparisons with heap integers retain
arbitrary precision. NaN and infinity keep their Python behavior.

[Codon's binary64 power](https://github.com/exaloop/codon/blob/e0cf82cc/stdlib/internal/types/float.codon#L317-L320)
uses the LLVM power intrinsic. A negative base and fractional exponent
can require a complex result in Python. Imre admits finite literal float
exponents for proven nonnegative bases, including sums of squares of
scalar locals. It retains Python's zero and overflow exceptions.

The [sweep pass](../../crates/imre-compiler/src/llvm/float_rows.rs)
recognizes repeated scans over fixed tuples with scalar fields and
lists of doubles. The [plan](../../crates/imre-compiler/src/llvm/float_rows/plan.rs)
tracks the tuple projections and requires that each row defines its
temporaries before use. It keeps only the immutable columns and the
addresses of mutable data across sweeps. The runtime issues a single
writable view per distinct list and reuses it if two rows alias. No
list can resize or call user code in the region. The bounded fast path
checks every input shape before the first update. A mismatch or full
table takes the original code. Arithmetic errors and interrupts during
execution leave completed writes in place and propagate immediately.
The [differential fixture](../../tests/fixtures/floats/row_sweeps.py)
covers late errors, the size limit, repeated references and empty loops.

## Private complex arithmetic

[Codon's complex value](https://github.com/exaloop/codon/blob/e0cf82cc/stdlib/internal/types/complex.codon#L20-L27)
has two floating fields. Its integer power operation uses repeated
squaring and its magnitude uses `hypot`. The Imre
[checker](../../crates/imre-compiler/src/frontend/complex.rs) can keep
both fields in scalar slots when the enclosing name cannot escape. Both
new values must be ready before either component is overwritten.

For integer power two, [code generation](../../crates/imre-compiler/src/llvm/complex.rs)
guards the input exponents before emitting strict products. The final
multiplication by the complex identity affects signed zero. A comparison
between a magnitude and a positive constant can usually compare squared
values. A wide interval around the boundary, nonfinite inputs, and
overflow all use the checked [runtime](../../crates/imre-runtime/src/floats/complex.rs).
The [differential cases](../../tests/fixtures/floats/private_complex.py)
include adjacent binary64 values on either side of a cutoff, signed zero,
exceptional powers and the prior binding after a failed assignment.

## Producer frames and short lists

[Codon #175](https://github.com/exaloop/codon/commit/bac6ae58)
introduced a separate generator optimization. Its
[current version](https://github.com/exaloop/codon/blob/e0cf82cc/codon/cir/transform/pythonic/generator.cpp)
checks what the consumer can observe and limits the growth of its
caller. Imre keeps the existing inline file cursor for a single
projection. A second branch, an exhaustion suite, or multiple suspension
points use the native resumable frame. This keeps calls, exceptions and
output in source order. Capture arguments at the call and start the
producer on the first pull.

A recursive producer can reveal its first item type before it makes the
recursive call. Record that fact separately from the function's return
type and recheck all yields against the inferred type. A recursive cycle
that cannot supply a first type still needs an annotation. A private
generator may survive across numeric counter initialization before one
consumer. The checker rejects a second use, a send, or suspension in a
protected region. [Resumption tests](../../tests/fixtures/iterator_pipelines/resume_producers.py)
cover early stops, exceptions in each frame, recursion and rebinding
arguments.

[Codon #143](https://github.com/exaloop/codon/commit/fd43d67f) and
[the current list pass](https://github.com/exaloop/codon/blob/e0cf82cc/codon/cir/transform/pythonic/list.cpp)
separate evaluation, sizing and copying. In Imre the
[lowering](../../crates/imre-compiler/src/llvm/operations/list_parts.rs)
limits the frame to 16 parts. An ordinary local, forward unit slice or
display contributes a range or an item. The runtime normalizes the
bounds, checks the combined size, reserves once and copies into a
fresh list. It retains each element, including arbitrary precision
integers and repeated references to one inner list. A later call can
mutate an earlier operand through an alias. Keep ordinary evaluation
in that case. The [differential fixture](../../tests/fixtures/containers/list_parts.py)
checks such mutations, huge bounds, empty sources and invalid steps.

Sorting a list of integer rows compares the live contents
lexicographically. Run all key functions before the first comparison.
Stable ties preserve distinct equal rows and their references in either
direction. In-place sorting without a key can permute the row owners
directly. [Tests](../../tests/fixtures/containers/row_keys.py) distinguish
rows by mutating them after the sort. These paths are exercised together
by Codon's `set_partition` program.

[Codon's static loop lowering](https://github.com/exaloop/codon/blob/e0cf82cc/codon/parser/visitors/typecheck/loops.cpp)
also shows when iteration is known before execution. For a direct
unpack of at most eight literal integer tuples with at most four fields,
Imre selects each field by a private index. The loop body appears once.
Normal unpacking handles duplicate targets. A computed entry, an integer
that requires a heap object or an observable list takes the general path.
[The tests](../../tests/fixtures/containers/literal_integer_rows.py) check
counter updates, early exit, exhaustion, and the effect of evaluating
every element before the first iteration.

## Recursive records and projected calls

A declared recursive edge in a class does not by itself imply a cycle
between instances. Imre permits a narrow case in which each edge must
point to an earlier instance. The [constructor check](../../crates/imre-compiler/src/frontend/recursive_records.rs)
requires direct stores of the parameters in order, with missing children
defaulting to `None`. It rules out subclasses, other writers, explicit
initialization calls and containers that could hide a back edge. Removing
just those proven edges leaves the usual cycle check in force. Two fields
may own the same child. Accessing a missing child still raises, even when
another child was present. The [link tests](../../tests/fixtures/classes/earlier_links.py)
exercise all three cases.

Direct calls to the same class in both arms of a conditional can establish
a result layout before checking the constructor arguments. Similarly, an
integer leaf and an integer recurrence can establish a fold's return
type. These hints do not bypass checking either branch. The inferred
parameter of a recursive visitor can widen to admit an optional link.
The [batch test](../../tests/fixtures/primitives/inferred_batches.py)
uses a separate fact about range cursors to infer the integer fields of
tuples appended to an empty list.

For a default that names another function, [Codon's initialization
history](https://github.com/exaloop/codon/commit/d8f88f9c) explains the
importance of binding time. A [closed wrapper](../../crates/imre-compiler/src/frontend/default_callbacks.rs)
in one module can call an earlier undecorated function directly. The
wrapper can be invoked positionally or as the sole callable in unary
`map`. A changed binding, an escaping wrapper or a caller overriding a
default invalidates this transformation.

The integer power operator can return a float for a negative exponent.
The [range proof](../../crates/imre-compiler/src/frontend/power_bounds.rs)
accepts `end - i` only if `i` comes from an increasing range whose
exclusive stop is at most `end + 1`. Follow single assignments through
checked constant offsets. A parameter's default is a constant only if
every call omits it. The [test](../../tests/fixtures/primitives/loop_powers.py)
includes the zero exponent at the final iteration.

[Codon's recursive effect analysis](https://github.com/exaloop/codon/commit/f9174b97)
distinguishes the provisional status of a recursive call from the effects
of a completed body. Imre checks every reachable body before allowing a
loop to [reuse a result](../../crates/imre-compiler/src/llvm/projections.rs).
A scalar function over an integer tuple must depend on exactly one
field. Only local arithmetic, field reads, construction of fresh records
and a small set of control operations are eligible. Effects anywhere
in the call graph invalidate reuse. Each call site has its own slot in
the calling frame for the last successful immediate key and result.
Boxed values clear it. A failed call cannot populate it. Suspension,
changing the recursion limit and observable identity preclude this
optimization. [Differential tests](../../tests/fixtures/callables/projected_calls.py)
vary the unused field, call an observable helper, repeat exceptions and
cross the immediate range.

## Checking row lengths before construction

Two independent costs arise when a generator builds a new list of rows,
tests it, and yields it conditionally. Most of the work on a rejected
list can be avoided if all the predicate sees is row lengths. Accepted
lists still have to be shallow copies with the right references.

The [consumer proof](../../crates/imre-compiler/src/llvm/operations/list_parts/filter.rs)
counts reads of the assigned local throughout the function. Every
read must belong to a direct test and its conditional yield immediately
following a definition. A use after the branch, a saved alias or a move
out of the local prevents this rewrite. This also handles a producer
that assigns the same local at multiple suspension points.

The [predicate analysis](../../crates/imre-compiler/src/llvm/operations/list_parts/predicate.rs)
accepts a single forward traversal that adds integer contributions,
possibly guarded by an integer comparison. It follows the cursor and
the source all the way from initialization to exhaustion. A contribution
may use constants, scalar arguments and the current row length. No call,
row access by value, mutation or observation of a previous temporary
can enter the computation.

The fast path walks a bounded number of rows in each source list. It
computes the lengths of newly joined integer lists from the lengths of
their parts. The input and operation bounds keep all intermediate sums
in range. Clipping, negative slice bounds, wide arguments, large lists,
pending signals and a full recursion budget resume the original
assignment and call. On success the ordinary materializer still builds
the actual list. The [differential fixture](../../tests/fixtures/containers/filtered_rows.py)
also exercises a predicate that changes an input and an unsuccessful
candidate that remains observable.

For all shallow copies the runtime normalizes unit-stride slices
directly. It reserves the entire destination before acquiring a block
of owners. The same acquisition primitive serves list repetition.
Every occurrence needs a reference, even if the source contains the
same row several times or two pieces overlap.

## Sorting private pairs

A sorted list of integer pairs can share the existing packed table
representation if it stays local and the program only observes one
field of each extracted tuple. The [analysis](../../crates/imre-compiler/src/pair_tables/flat.rs)
follows aliases and checks every use of a connected group before changing
its layout. Read the field when the tuple is extracted. A later sort,
append or reassignment through a second name must leave that value
unchanged. Passing out a row or reading two different fields of the same
tuple retains the ordinary representation.

For compact pairs the [runtime](../../crates/imre-runtime/src/objects/pair_tables.rs)
orders the two signed components together. Rotating the packed word puts
the primary field first. Flipping each sign bit gives the associated
unsigned order. Complementing that key reverses the ordering while the
stable sort preserves ties. If either component needs a wider representation,
compare the owned integers directly. [Tests](../../tests/fixtures/containers/sorted_pair_list.py)
check ties, sign and representation boundaries, empty lists, exceptions
and values that survive another sort.

## Canonical integer equality

The [comparison emitter](../../crates/imre-compiler/src/llvm/operations/comparisons.rs)
can use a single machine comparison for exact integer equality when either
operand is known to fit the tagged range. Every tagged integer has an odd
word. A canonical heap integer has an even word and lies outside that range.
If the compiler knows neither tag, checking the low bit of the bitwise OR
covers both mixed cases and the two-tagged case. Two heap handles can
represent the same number at different addresses. They still need numeric
comparison. Ordering requires both tags before comparing machine words.

The [regression](../../tests/fixtures/primitives/tagged_equality.py) covers both
ends of the tagged interval, independently allocated equal numbers, cancellation
back into the interval, and short-circuiting across mixed comparisons.

## Passing integer-list storage through helper calls

Codon's [capture analysis](https://github.com/exaloop/codon/commit/01840deb)
distinguishes changing a value from keeping it alive after a call. In
Imre a local integer list can survive many calls to a scalar helper
without ever moving. The [call analysis](../../crates/imre-compiler/src/llvm/int_buffers/calls.rs)
counts uses of each written parameter and allows only indexed reads
and replacements. A helper may finish by calling another function if
that call gets none of the selected parameters and no path reads the
views afterwards.

For an eligible direct call, forward the current storage pointer and
length beside each ordinary list argument. The caller still owns the
list. Load each element where the source reads it, even when two
arguments refer to one list. The original entry remains callable and
obtains current views when the caller cannot supply them. Check indices
at each access and acquire replacement owners before releasing old ones.
The [differential case](../../tests/fixtures/primitives/fixed_list_calls.py)
covers aliases, reordered arguments, partial stores on failure, inline
and spilled storage, and integers beyond the immediate range.

## Integer scans and exact division

[Codon's factorial table](https://github.com/exaloop/codon/commit/30152fba)
also makes it possible to remove a division from a numeric worker.
A nonnegative dividend below `2**62` and an immediately available
factorial divisor determine an exact quotient from the high half of a
widening product and a shift. The compiler rounds the reciprocal up.
For divisor `d` greater than one, choose `s = floor(log2(d)) - 1`.
The upward error in the scaled quotient is strictly less than
`1 / (4 * 2**s)`, which is at most `1 / d`. Even the last dividend
before a multiple of `d` stays below the next quotient. Subtracting the
product yields the remainder. A divisor of one has a separate identity
case. A new definition or control-flow join invalidates the saved table
index. Negative operands, boxed integers and unsupported operations keep
Python arithmetic and its exceptions.

The [private-list scan](../../crates/imre-compiler/src/llvm/integer_workers/scan.rs)
can carry one updated element in a register if a unit-stride traversal
of the same list never reads that element as a scanned value. Check both
endpoints, the target, remaining iteration budget and overlap first. An
empty scan leaves the loop variable alone. For a nonempty scan restore
the last visited index and publish the result only after the width
check. [The fixture](../../tests/fixtures/primitives/private_scans.py)
covers overlapping reads, a conditional divisor replacement, both scan
directions and a failure after earlier successful reads.

For ordinary floor division and remainder the tagged result cannot be a
raw zero. The runtime fallback alone inspects pending errors. It converts
the placeholder result to zero on failure. Generated code checks that word
before treating it as an owner. [Division tests](../../tests/fixtures/primitives/checked_quotients.py)
keep a second heap integer live across both error handlers.

The [bounded integer traversal](../../crates/imre-compiler/src/llvm/operations/indexed_walk.rs)
uses an existing stable list view. Each iteration checks the signal flag,
the element tag and signed overflow before committing a write. A guard
failure returns the index of the untouched iteration and the subtotal.
The ordinary loop resumes there, including its exhaustion suite. This
preserves prior mutations through aliases when a later addition raises
or grows a heap integer. [Tests](../../tests/fixtures/primitives/indexed_walk.py)
exercise constant strides, lowest-set-bit steps, reversed ranges and
loop limits that change inside the body.

## Launching an explicit helper

A full application can spend more time starting a tool than formatting
its results. The [Codon subprocess adapter](live_subprocess.py) carries
the command, directory, environment and both streams across a native
interface. Keep these as observables when changing the launcher.

On Linux with glibc, [the Imre launch path](../../crates/imre-runtime/src/objects/processes/capture_spawn.rs)
can pass an explicit executable, argument array and environment to
`posix_spawn`. It requires unmodified stdin, separate pipes for stdout
and stderr and ordinary child attributes. The file actions duplicate
the pipe ends, change directory when requested and close the other
descriptors. Both glibc extensions must be available. The child restores
the usual signal defaults. The parent retains the same pipe owners,
status handling and timeout logic.

Keep argument validation and environment-key rules attached to Python's
original choice of launch method. A failed file action or failed exec
before the image starts leaves the ordinary launcher responsible for
reporting the exact filename and exception. A successful launch is
never repeated. PATH search, inherited environments, passed descriptors,
pre-exec code and custom child attributes use the general path. The
[differential test](../../tests/fixtures/processes/explicit_capture.py)
checks stdout and stderr, a nonzero status with both values of `check`,
missing programs and invalid directories.

## Boundaries worth preserving

[Codon's string and bytes update](https://github.com/exaloop/codon/commit/b02976c4)
accepts omitted bounds on either side of a search. A simple slice loses
the distinction between an empty window at a valid offset and a start
beyond the input. Imre [normalizes bounds](../../crates/imre-runtime/src/objects/text/search.rs)
before looking for the first, last or next non-overlapping match. UTF-8
matches use byte search and return scalar offsets. A valid empty needle
counts scalar boundaries in text and byte boundaries in bytes. The
[differential cases](../../tests/fixtures/text/search_bounds.py) cover
integers wider than a machine word, NULs, repeated substrings, invalid
byte values and the order of evaluating the bounds.

Two lessons already have direct checks in the fork. The
[keyword ordering change](https://github.com/exaloop/codon/commit/9e193926)
separates argument evaluation from parameter binding. The
[keyword-rest fixture](../../tests/fixtures/calls/keyword_rest.py)
checks left-to-right side effects and insertion order independently.
[Comparator wrappers](https://github.com/exaloop/codon/commit/3a63d814)
can invoke arbitrary Python code during comparison. Keep the
[existing callback path](../../tests/fixtures/callables/cmp_to_key.py)
separate from sorting a permutation of immutable keys.

[Codon's ordered-table fix](https://github.com/exaloop/codon/commit/bbb8c7c7)
covers signed perturbation, deleted slots and ownership at popitem.
Imre uses an integer prefix plus a hashbrown tail. It must check actual
keys on residue matches and preserve insertion order across reinsertion.
Copying Codon's probing algorithm would bypass those invariants.

[Reaching definitions](https://github.com/exaloop/codon/commit/5cc2834c)
groups equivalent definitions and visits set bits in the queried range.
Imre's assignment snapshots already share sparse 64-bit words and retain
origins only on agreement. No dense whole-program definition matrix is
needed for the local transformations here.

[NumPy fusion](https://github.com/exaloop/codon/commit/d3eb753b) relies on
array dtype, shape, broadcasting, alias and evaluation-order rules. A list
buffer has a different contract. An NPBench kernel needs equivalent native
array support, input initialization and output validation before it can
be included. The same applies to GPU execution and explicit OpenMP
scheduling. Record the serial Python source separately when the Codon
catalogue selects a parallel implementation.

Every [NPBench worker](https://github.com/exaloop/codon/blob/e0cf82cc/bench/refresh.py)
starts with `import numpy as np`. The optional `--numpy-site` check records
the kernel names, verifies the package path and version in CPython and
checks that first line with Imre against the same installation. A failure
blocks the suite before any individual kernel runs. A successful import
requires a fresh evaluation of kernel coverage. Imre's native float32
matrix provider does not supply the NumPy API.

## Reproduction

Build the release compiler and runtime from the fork. Set `CODON` to
the installed CI executable and `CHECKOUT` to the matching Codon checkout.
Use new output paths. These commands run from Imre's root on Linux.

```sh
cargo build --release --locked -p imre-compiler -p imre-runtime -p imre-runtime-jemalloc
RUNTIME=target/release/libimre_runtime_jemalloc.a
mkdir -p benchmarks/local
uv pip install --python python3.14 --target benchmarks/local/numpy-site \
  --only-binary :all: --no-deps numpy==2.4.6
python3.14 benchmarks/kernels/run.py --codon "$CODON" --samples 12 --applications \
  --runtime "$RUNTIME" --cpu "$CPU" \
  --output benchmarks/local/kernels.json
python3.14 benchmarks/codon_applications.py --codon "$CODON" --runtime "$RUNTIME" \
  --checkout "$CHECKOUT" --word-source "$WORDS" --taq-source "$TAQ" \
  --numpy-site benchmarks/local/numpy-site \
  --output benchmarks/local/apps
```

The optional kernel mode uses the same three-engine permutations with
Codon in the reference slot. It checks the unchanged source against
CPython and the suite's independent checksums. Report wall and inner
medians separately. The startup control has no meaningful inner time.
Peak RSS is a separate measurement. Compile time is excluded.
The CLI comparisons include the original terrain grids, road routing,
dependency planners, the storage probes from `layout_profile.py` and a
pinned Ruff source search. The mixed batches require exact recovered
diagnostics. A different message disqualifies the pair before timing.
Codon's [assertion formatter](https://github.com/exaloop/codon/blob/e0cf82cc/stdlib/internal/internal.codon)
adds a prefix and a source location. For each failed original batch the
runner retains the mismatch and tries a separate `batch_explicit` case.
It rewrites the two message-bearing assertions in the Codon copy of the
parser as conditional raises of `AssertionError`. Both versions use the
same conditions, messages, input, Imre binary and independent oracle.
The validator compares the complete output without stripping paths.

The application probe obtains its catalogue from Codon's own
`bench/refresh.py`. Pass the prepared text input used by that suite and
`--taq-source` for a prepared TAQ file. It tries both compilers for each
entry, even if the first build fails. It keeps build failures, diagnostic
logs, source and binary hashes, one discarded warmup, and per-run
timings. Compilation, input preparation and CPython references for all
selected cases finish before the first native warmup. The runner compares
bytes first, then uses the pinned suite's numeric and
line-order comparator for a difference. Per-engine hashes and the
`byte_exact` flags record which results matched literally. Images must
always match. A validation failure cannot count as a win. The extra historical
sum is outside the current public catalogue. The quick setting is for
development only. An optional `--oracles DIRECTORY` saves the untimed
CPython outputs for repeated local builds. The cache checks the Python
executable and version, source bytes, arguments, and the prepared input
digest. Use a trusted local directory. Omit the option to rerun CPython.
To prepare the reference compilers' outputs ahead of timing, add
`--build-only --codon-builds DIRECTORY`. This first run builds both engines
and stops before staging large inputs. Use a fresh `--output` path for
the timed run and keep `--codon-builds DIRECTORY` alone. The runner builds
Imre afresh. It verifies the Codon executable against its record, including
the worker source, variant, flags, machine architecture, compiler, shared
libraries and standard library. Keep this local directory on the same host.
Both native checks and all timing rounds run on every timed invocation.
When the upstream runner selects `time.perf_counter()`, both native
programs keep that call. Imre uses the platform monotonic clock for
`perf_counter` and `monotonic`, with integer nanosecond versions available.

The application command keeps the upstream `OMP_NUM_THREADS=1` setting.
Fannkuch explicitly requests four workers. The prime counter takes its
team size from the environment. Run both on a single allowed CPU as a
separate check, then give the prime counter one thread per allowed CPU.
The two serial source variants remain eligible in both comparisons.
Keep the same compiler flags and other input options. For example, with
CPUs 0–3 available, prefix the application command with `taskset -c 0`
and add `--only fannkuch primes`. For the second check use
`taskset -c 0-3` with `--only primes --omp-threads 4`. Choose fresh
output directories and score their reports as `apps_one.json` and
`apps_omp.json`. Check the recorded affinity and thread count in each
report. A process pinned to one CPU may still start multiple threads.

For Imre's adapted applications, add `--codon-ci` to the existing
[builder](README.md). The original 0.20.4 checks remain the default.
Use `--native-cpu` to allow Codon's normal host instruction selection.

## Parallel reductions and Unicode

Codon's [OpenMP pass](https://github.com/exaloop/codon/blob/e0cf82cc/codon/cir/transform/parallel/openmp.cpp)
checks the exact operation and identifies the shared operand before it
outlines a reduction. [The subtraction change](https://github.com/exaloop/codon/commit/dbeb340a)
shows why a parallel combination needs its own algebra. Imre uses integer
min and max here. Repeating the initial seed in each stripe is valid because
both operations are idempotent. A shared sum would double-count its seed.

The [compiler](../../crates/imre-compiler/src/llvm/integer_workers.rs)
accepts an independent body with one private repeated integer list.
It can inspect a direct producer and lower that producer with its consumer.
The caller must be able to discard all other per-iteration writes. A local
read before a definite assignment, an escape, a Python callback, a source
frame or user threading blocks this path. Each worker has its own fixed
storage for up to 64 words, signed 63-bit inputs and a budget for nested
loops. A worker cannot hold a Python reference. It checks indices, integer
results, divisors and the interrupt flag before any caller state changes.

The [runtime](../../crates/imre-runtime/src/integer_reduction.rs) evaluates
small ranges on the caller and stripes large ranges across available CPUs.
All workers finish before the caller updates the accumulator, loop target
and cursor. A guard failure discards the entire speculation. The original
loop then executes in source order, including any exception and its location.
The inner-loop budget lets later nonterminating work yield to an earlier
exception. Plain native mode keeps the ordinary loop.

Codon's [Unicode change](https://github.com/exaloop/codon/commit/ffc66ad2)
introduced constant-width character storage chosen from the largest character.
[Repetition](https://github.com/exaloop/codon/blob/e0cf82cc/stdlib/internal/types/str.codon)
doubles an initialized prefix. Imre already doubles UTF-8 bytes and promotes
some private cursors to fixed-width scalars on a second scan. For an immutable
repeated literal, every full rotation contributes the same byte width,
character count, ordinal sum and number of matches. A direct or indexed
reduction can advance over these rotations without allocating a decoded
copy. Leave the final pull and any out-of-range access in the ordinary code.
Multiple definitions, a variable pattern or an unrelated consumer retain
the ordinary cursor rules.

## Inputs and adapted commands

For TAQ, set `TAQ` to the uncompressed prefix of the NYSE
[July 2026 sample](https://ftp.nyse.com/Historical%20Data%20Samples/DAILY%20TAQ/EQY_US_ALL_NBBO_20260701.gz).
The first ten million lines, including the header, contain 1,148,193,949
bytes with SHA-256 `f4d74447666b9455689d9cc4fcc9c45eed4f6533ac862c8ddd227195f5b804f4`.
The 2022 example in the upstream README and the 2025 URL in the
older shell runner returned HTTP 404 on December 30, 2026.
Codon's current runner takes a supplied file and limits its line count.
Compare binaries against one another on the same input. Historical
timings used different data.

The older [shell runner](https://github.com/exaloop/codon/blob/e0cf82cc/bench/run.sh)
also passes the ten-million-line prefix to `word_count`. This input has
many distinct tokens. Measure it separately from the text corpus below.
Reuse the application flags, use a fresh reference directory, and verify
that the input digest matches the `taq` application.

```sh
taskset -c "$CPU" python3.14 benchmarks/codon_applications.py \
  --runtime "$RUNTIME" --codon "$CODON" \
  --checkout "$CHECKOUT" --only word_count --taq-as-words --taq-source "$TAQ" \
  --oracles benchmarks/local/word-taq-oracles --samples 6 \
  --output benchmarks/local/apps_taq_words
cp benchmarks/local/apps_taq_words/results.json benchmarks/local/apps_taq_words.json
```

The word-count corpus uses the Python source files from the two commits
above and the fork's pinned Ruff dependency. The generator checks the
final digest. The complete-line prefix is 16,777,211 bytes across 527,252
lines with SHA-256 `064c5894b1b848f1a1eb6dbb05821235233bb40b8faf77329bf20d9f9abc4239`.
`RUFF` is a local Git checkout containing the Cargo.lock
revision. Supply a new path for `WORDS`.

```sh
python3.14 benchmarks/codon_native/word_corpus.py \
  --codon-checkout "$CHECKOUT" --ruff-checkout "$RUFF" --output "$WORDS"
```

For the catalog and conformance programs, use the same filenames as the
Codon builder in both native directories. Compile each package's
`__main__.py` and `compute.py` with Imre at O3 and `--module-root examples`.
Use a prepared [conformance input](../../examples/conformance_report/README.md)
with different old and new diagnostic lists. The runner also compares the
new list to itself. It checks the complete file and stdout against CPython,
requires an empty stderr stream and resets the destination before each
child process. The zero-round controls still include input and output.

```sh
IMRE_TOOLS="$PWD/benchmarks/local/imre-tools"
CODON_TOOLS="$PWD/benchmarks/local/codon-tools"
mkdir -p "$IMRE_TOOLS"
cargo build --locked --release --manifest-path benchmarks/native_platform/Cargo.toml
python3.14 benchmarks/codon_native/build.py --codon "$CODON" --codon-ci --native-cpu \
  --conformance-scanner --conformance-classification --conformance-grouping \
  --conformance-stdout --output "$CODON_TOOLS" \
  --platform-library "$PWD/benchmarks/native_platform/target/release/libimre_benchmark_platform.so"
for package in python_catalog conformance_report; do
  for entry in __main__ compute; do
    suffix=
    if [ "$entry" = compute ]; then suffix=-compute; fi
    target/release/imre build "examples/$package/$entry.py" --module-root examples \
      --runtime "$RUNTIME" --opt-level 3 --no-cache -o "$IMRE_TOOLS/$package$suffix"
  done
done
python3.14 benchmarks/codon_tools.py --imre "$IMRE_TOOLS" \
  --codon "$CODON_TOOLS" --inputs "$INPUTS" --cpu "$CPU" \
  --samples 8 --rounds 4 --output benchmarks/local/core.json
```

To audit source staging without recompiling Codon, repeat the
`codon_native/build.py` command with `--stage-only` and a fresh output
directory. Compare the `generated` dictionary in `source-record.json`
to the one in the original `build-record.json`. It includes the digests
of the entry points and the package files the compiler reads.

For the complete run, set `SUITE` to the conformance directory from
`python/typing` revision `835b70f3f795f8e061b1f7621178515b0a77a0ad`.
Use the same ty executables that supplied the original captures.
Copy the isolated drivers next to the package so that their absolute
imports resolve from one module root.

```sh
stage="$IMRE_TOOLS/sources"
mkdir "$stage"
cp -R examples/conformance_report "$stage/"
for part in scanner classification grouping; do
  cp "benchmarks/conformance_$part.py" "$stage/"
  target/release/imre build "$stage/conformance_$part.py" --module-root "$stage" \
    --reachable-only --runtime "$RUNTIME" --opt-level 3 --no-cache \
    -o "$IMRE_TOOLS/conformance_report-$part"
done
python3.14 benchmarks/conformance_grouping_inputs.py \
  --archive benchmarks/results/2026-10-22-collector-ownership-study.tar.xz \
  --output benchmarks/local/panels
python3.14 benchmarks/stream_catalog_benchmark.py prepare --directory benchmarks/local/streams
python3.14 benchmarks/codon_tools.py --imre "$IMRE_TOOLS" --codon "$CODON_TOOLS" \
  --inputs "$INPUTS" --cpu "$CPU" --samples 8 --live-samples 24 --rounds 4 \
  --sections core reports streams grouping classification scanner live \
  --panels benchmarks/local/panels --streams benchmarks/local/streams \
  --live "$SUITE" "$OLD_TY" "$NEW_TY" --output benchmarks/local/tools.json
```

The larger panels use the original project's complete output checks.
Transcript dumps and alias tests serve as validation controls only.
Live cases include the two external ty processes in each engine's time.
Use 24 alternating samples per engine for all six of these cases to
reduce the influence of subprocess timing variation. The other tool
cases use eight samples.

The [original reporter](../conformance_program_benchmark.py) runs
the pinned Ruff CLI unchanged under Imre and CPython. Codon and Rust
use their stdout ports. The replay cases audit the working directory
and every analyzer argument before timing. Use both the original
146-file suite and its tenfold expansion. Live cases invoke both real
ty executables on the original suite. All require identical stdout
and an empty stderr stream.

```sh
platform=benchmarks/native_platform
cargo build --release --locked --manifest-path benchmarks/reference/conformance_report/Cargo.toml \
  --bin conformance-report-reference --target-dir "$platform/target"
target/release/imre build examples/conformance_report/upstream/conformance.py \
  --runtime "$RUNTIME" --opt-level 3 --no-cache -o "$IMRE_TOOLS/conformance-upstream"
python3.14 benchmarks/conformance_program_benchmark.py \
  --fixtures benchmarks/local/panels --checkout "$SUITE" --python "$(command -v python3.14)" \
  --imre "$IMRE_TOOLS/conformance-upstream" --codon "$CODON_TOOLS/conformance_report-stdout" \
  --rust "$platform/target/release/conformance-report-reference" \
  --compiler target/release/imre --runtime "$RUNTIME" --cpu "$CPU" \
  --live "$OLD_TY" "$NEW_TY" --live-cpus "$CPU" --cycles 2 \
  --output benchmarks/local/reporter.json.gz
```

Use [memory_program_benchmark.py](../memory_program_benchmark.py) for the
original memory report and [Ruff's replay instructions](../../examples/ruff_ecosystem/README.md)
for the pinned diagnostic captures. Prefect includes the `compat-tests`
submodule. Its omission changes both input hashes and the report.

### Typed memory reports

The [typed comparison](../codon_memory.py) uses the same workloads,
measurement function and output-tree validation as
[memory_benchmark.py](../memory_benchmark.py). This covers the two
captures, distinct-name copies, directory layouts, empty control,
preload controls and eight rounds of decoding preloaded text. Each of
the six engine orders occurs twice. The timed programs include the
typed CPython port, Imre and Codon.

The Codon entry points share the existing native JSON model and sort
adapter. The file command uses the original sibling staging and atomic
replacement code with the same native temporary-directory adapter as
the conformance reporter. The compute entry keeps the original
`len(rendered)` checksum. Both compilers count Unicode characters.
The validator also checks the full rendered text. This comparison covers
well-formed, in-range reports.

```sh
target/release/imre build examples/memory_report/__main__.py --module-root examples \
  --runtime "$RUNTIME" --opt-level 3 --no-cache -o "$IMRE_TOOLS/memory-port"
target/release/imre build examples/memory_report/compute.py --module-root examples \
  --runtime "$RUNTIME" --opt-level 3 --no-cache -o "$IMRE_TOOLS/memory-port-compute"
python3.14 benchmarks/codon_memory.py build --compiler "$CODON" \
  --platform-library benchmarks/native_platform/target/release/libimre_benchmark_platform.so \
  --codon benchmarks/local/codon-memory
python3.14 benchmarks/codon_memory.py compare --imre "$IMRE_TOOLS" \
  --codon benchmarks/local/codon-memory --cpu "$CPU" --samples 12 \
  --output benchmarks/local/typed_memory.json.gz
```

The separate process run shares [the project's process workloads](../memory_process_benchmark.py).
It checks both `ty` binaries (0.0.89 and 0.0.90) and all 36 source hashes
against the example's capture manifest before running anything. Ruff
`4683270c69cbdaf6ad64d3f983fc458d5a43b41f` has the matching scripts.
An untimed wrapper records each child's arguments, working directory,
exit status and raw streams. The oracle checks the published report
and transcripts against that same invocation. Timed runs use the
analyzers directly. They also include controls for empty children,
transcript publication, 64 small projects, two larger projects and the
corresponding filesystem and compute workloads.

```sh
cargo build --release --locked --manifest-path benchmarks/reference/memory_report/Cargo.toml \
  --bin memory-report-producer --target-dir benchmarks/native_platform/target
python3.14 benchmarks/codon_memory.py build --compiler "$CODON" --process \
  --platform-library benchmarks/native_platform/target/release/libimre_benchmark_platform.so \
  --codon benchmarks/local/codon-memory-process
python3.14 benchmarks/codon_memory.py compare --imre "$IMRE_TOOLS" \
  --codon benchmarks/local/codon-memory --cpu "$CPU" --samples 12 \
  --process-runner benchmarks/local/codon-memory-process \
  --producer benchmarks/native_platform/target/release/memory-report-producer \
  --old-ty "$TY_089" --new-ty "$TY_090" --ruff-source "$RUFF_OCT" \
  --output benchmarks/local/process_memory.json.gz
```

## Pinned open-source scripts

Run the original catalogue through [codon_compare.py](../oss/codon_compare.py).
The same manifests, reference digests and mutated-file controls apply.
A script that compiles can still produce a different result.

```sh
python3.14 benchmarks/oss/codon_compare.py --codon "$CODON" --cpu "$CPU" \
  --runtime "$RUNTIME" --samples 6 --output benchmarks/local/oss.json
python3.14 benchmarks/oss/codon_compare.py --codon "$CODON" --cpu "$CPU" \
  --literal-continuations --only bedtools systemd-gperf godot-copyright \
  --runtime "$RUNTIME" --samples 6 --output benchmarks/local/literal.json
python3.14 benchmarks/oss/codon_compare.py --codon "$CODON" --cpu "$CPU" \
  --python3-print --only kaldi-filt kaldi-scores micropython llvm-ladder galaxy-fastq \
  --runtime "$RUNTIME" --samples 6 --output benchmarks/local/future.json
python3.14 benchmarks/oss/codon_compare.py --codon "$CODON" --cpu "$CPU" \
  --argument-values --only vg odgi lldb-enum gcc-param zephyr-strerror \
  zephyr-strsignal zstd-version llvm v8-asm numpy-docs pytorch-wrap \
  esp-softfloat pytorch-hsa llvm-microtasks llvm-ladder \
  --runtime "$RUNTIME" --samples 6 --output benchmarks/local/arguments.json
python3.14 benchmarks/oss/codon_compare.py --codon "$CODON" --cpu "$CPU" \
  --path-walk --only grpc-tracers grpc-includes grpc-banned grpc-deprecated \
  --runtime "$RUNTIME" --samples 6 --output benchmarks/local/walk.json
python3.14 benchmarks/oss/codon_compare.py --codon "$CODON" --cpu "$CPU" \
  --native-apis --only blender-bytes blender-cmake cmake galaxy-fasta galaxy-length \
  godot-headers libadwaita-palette libvirt-merge meson-clean verkko duckdb-extensions \
  harfbuzz llama.cpp lwip-sarif systemd bazel-lock ruff-checksums uv-checksums \
  wireshark-ignore \
  --runtime "$RUNTIME" --samples 6 --output benchmarks/local/apis.json
python3.14 benchmarks/oss/codon_compare.py --codon "$CODON" --cpu "$CPU" \
  --native-apis --only esp-rom espnet-split \
  --runtime "$RUNTIME" --samples 6 --output benchmarks/local/esp.json
```

An optional `--codon-builds DIRECTORY` saves the Codon executables and
ordinary build diagnostics from these commands. Use a separate, trusted
local directory on the same machine for each configuration. The runner
checks the compiler, shared libraries, standard-library sources, build
flags, input script, staged entry point, future shim and executable
digests on reuse. Codon embeds `__file__` at compile time. The runner
recreates a clean directory at the same location on each pass and
checks the absolute source path for entries that reference `__file__`.
For these entries it installs any Codon adapter at that path during
compilation and restores the staged script before the other builds.
Combine with `--build-only` in a preliminary run to
prepare Codon separately. The timing run always builds Imre, runs the
controls and collects new samples. No timing enters the build cache.

The second command is a separate compatibility experiment. The pinned
Codon build retains a leading backslash and newline in a triple-quoted
literal, changing the original output by two bytes per occurrence. The
option removes that continuation from the staged script for all engines.
It requires an unchanged Python syntax tree and verifies the original
output checksums. Keep the failed original cases visible.

The third command supplies a temporary Codon module containing the
single binding `print_function = True`. It requires one plain, unused
`from __future__ import print_function` declaration. All engines run
the same script. No embedded Python execution is enabled.

The fourth command uses the [typed projections in Codon's argparse](https://github.com/exaloop/codon/blob/e0cf82cc/stdlib/argparse.codon)
for the arguments passed to the workload. Codon still parses the full
command line. The staged copy unboxes strings, integers, lists of strings
and paths at their original use sites. It also supplies the original
module docstring for parser descriptions, and the same future import
shim where needed. The adjacency-list reader declares its integer sets,
the version reader projects the three mandatory regular-expression
groups to strings, and the LLVM symbol exporter uses one native write
per element in place of `writelines`. For the LLDB enum generator,
remove the two leading
literal continuations in the Codon copy after checking the syntax tree.
Otherwise the generated header contains two extra backslash lines.
The report records the source diff and digest.
CPython and Imre continue to use the unmodified script. Check successful
invocations and negative controls separately, particularly for optional
arguments that are absent on an error path.

The directory checks use only the one-argument form of `os.walk`.
The Codon adapter wraps its standard library's `Path.walk`, converting
each directory back to a string and retaining the leading `./` when
starting at `.`. These fixtures use ordinary files, directories and
hard links. Directory symlinks would have different semantics. Codon's
`findall` always returns the complete match. The tracer adapter collects
the two captured groups from each match of the same expression using
`finditer`. The include check uses individual writes inside a context
manager for `writelines`. Check the original exit status and file bytes.
The recorded source diffs include each change.

The final two commands adapt the named Codon copies. CMake and Godot
write the same elements one at a time. A successful CMake `open` returns
a truthy file. Its output handle needs an explicit close to flush the
last buffer before process exit. The Verkko intersection consumes a set of the input
strings. Libvirt declares the lists stored in its dictionary.
Galaxy's length calculator uses the largest signed slice stop for an
omitted positive bound. Its FASTA filter requires Python 2.4 or later.
Reading the major and minor components by name still failed this
assertion. [Codon's version tuple](https://github.com/exaloop/codon/blob/e0cf82cc/stdlib/sys.codon)
identifies the compiler. The compatibility copy therefore checks for
Codon 0.20.9 on that platform and keeps the Python version check
elsewhere. The original entry remains in the unmodified catalogue.
The Meson tree uses
the same walk adapter and a native list annotation. The Blender byte adapter
converts the input integers to bytes, checking every element before
storing it in a Codon byte buffer. It closes the output and input
explicitly before returning. Relying on collection at process exit
left an empty file despite the correct byte count on standard output.

Blender's CMake option lister uses `re.MULTILINE` to find options after
the first line. The original Codon program printed only a newline.
The separate Codon copy moves the flag into the pattern as `(?m)`.
It scans the same file in one pass and uses match offsets into the
original string. Both spellings give byte-identical output in CPython
on the pinned input. The ordinary run keeps the original mismatch.

The libadwaita palette generator matches one SCSS line at a time.
Python's `$` matches immediately before a final newline. With the
original pattern Codon printed the table frame without its colors.
The Codon copy uses raw regex escapes and `(?m)` to keep that boundary.
On the pinned lines CPython gives the same offsets and captures for
both patterns. The comparison still requires the complete HTML output.

Codon lacks Python's `fnmatch` module. The Wireshark adapter calls
POSIX `fnmatch` with flags zero for each pattern and path. An asterisk
can then match slashes and leading dots, and zero means a match.
This comparison is limited to the pinned ASCII input without escapes
or bracket expressions. On Linux all 65,568 combinations of 16 patterns
and 4,098 paths agreed with Python's `fnmatchcase`. The script still
reads the configuration and standard input and filters paths in order.

The ESP ROM generator reads ASCII dates from a JSON table. On Linux
the compatibility copy joins paths with `os.path.join`, projects the
JSON fields and supplies an empty default for the optional ROM
directory. Its indentation helper skips blank lines. It encodes each
date slice as UTF-8 and folds up to four bytes in little-endian order,
including the final short slice. The runner checks the output for each
target and for an unknown target.

The ESPnet splitter reads a key file and a length file and writes four
parts. The compatibility copy projects the parsed paths, preserves the
usage string, writes the missing-length warning to standard error,
declares the nested list type and writes lines in order. The original
`assign` function still computes the median, sorts keys with the original
tie break and maintains the heap. Check all four files, including their
line order. Keep these two comparisons separate so that the existing
script series remains reproducible.

DuckDB and HarfBuzz use path reads and writes to copy regular files.
DuckDB also projects the two path arguments. HarfBuzz retains the
module usage string. The OpenCL generator in llama.cpp writes its one
usage message to standard error with the original logger name and
level. The lwIP SARIF checker projects JSON scalars and iterates arrays
using Codon's JSON methods. A bad rule index still raises a list
subscript error. The Bazel lockfile and the two artifact manifests
use the library's JSON null test or string accessor as appropriate.
The manifests insert a checksum object only for a missing key, preserving
any other checksums. Both project their path arguments after parsing.
The systemd script uses a [default-dialect CSV
reader](../oss/codon_csv.py) in place of the missing standard module.
It reads the complete UTF-8 registries, including quoted fields, before
the original sort and text formatting. Its staged header uses the same
checked continuation edit. The catalogue verifies the original bytes
and filesystem effects for all three engines. These comparisons measure
the specific implementations above, including their library costs.

In-tree programs resolve paths relative to their own entry points. One
of the checks also counts all files in the tree. As in the original
runner, the staged directory contains just one executable called
`native` beside the script. Each native engine runs through a hard link
at that path. Link changes take place outside the timer.

### Source CLI latency

The [CLI comparison](../oss/codon_latency.py) takes the four latency
jobs from [the catalogue runner](../oss/run.py). It runs the same
build, fresh run, repeat run and edited run on both compilers. A build
probe establishes whether each original script is available. Only the
probe can reuse `--codon-builds` records. The CMake, systemd and Verkko
jobs use the documented native API adjustments if the original builds
fail. Keep the probe diagnostics alongside the staged source digests.

Each timed group starts with a clean cache directory. Verify the
standalone executable outside the build timer, require the prescribed
cache events from Imre, and check every output, including the extra
line after editing the program. The column named `cached_run` corresponds
to repeating the source command with the first build's cache directory.
Codon's `run` command compiles the source on each invocation.
The direct native executable timings above measure a separate use case.
The engine order alternates on each round. Use the normal cached
toolchain, either system Clang 18 or the compiler's adjacent
`imre-toolchain` directory. An explicit `--clang` disables this cache.

```sh
python3.14 benchmarks/oss/codon_latency.py --compiler target/release/imre \
  --runtime "$RUNTIME" --codon "$CODON" --cache benchmarks/local/oss \
  --cpu "$CPU" --samples 6 --output benchmarks/local/latency.json
```

[Codon #886](https://github.com/exaloop/codon/commit/944f7e54)
introduced a shorter release pipeline. Its
[LLVM driver](https://github.com/exaloop/codon/blob/e0cf82cc/codon/cir/llvm/optimize.cpp#L1708-L1715)
selects O2 for that mode and skips a second optimization pass.
Imre can overlap [independent object builds](../../crates/imre-compiler/src/build_cache.rs)
when more than one core is available. The latency comparison pins both
tools to a single CPU. To check the cost of the two release pipelines,
repeat the command above with `--codon-quick` and a fresh output such as
`benchmarks/local/quick/latency.json`. Use a separate probe directory if
caching. The probe, build, first invocation, repeated invocation and
edit all use `-release-quick -numerics=py`. Keep the two sets of medians
separate to show the effect of changing flags.

## Runtime and value-layout comparisons

The [runtime comparison](../codon_runtime.py) uses the original six
fixtures, independent oracles, two warmups, and all six permutations of
the three engines. Build the Imre tools into `IMRE_TOOLS` with the
package names in `runtime_suite.PROGRAMS`. For the two single-file
drivers, use their package directory as the module root. Use
`--module-root examples` for package entry points. The conformance
binary also runs in the catalog and conformance comparisons.

```sh
python3.14 benchmarks/codon_runtime.py prepare --codon "$CODON" \
  --codon-report "$CODON_TOOLS/conformance_report" --output "$CODON_RUNTIME"
python3.14 benchmarks/codon_runtime.py compare --imre "$IMRE_TOOLS" \
  --codon "$CODON_RUNTIME" --cpu "$CPU" --output benchmarks/local/runtime.json
python3.14 benchmarks/codon_runtime.py compare --imre "$IMRE_TOOLS" \
  --codon "$CODON_RUNTIME" --cpu "$CPU" --components \
  --output benchmarks/local/components.json
python3.14 benchmarks/codon_runtime.py prepare --codon "$CODON" \
  --wide-inventory --output "$CODON_WIDE"
python3.14 benchmarks/codon_runtime.py compare --imre "$IMRE_TOOLS" \
  --codon "$CODON_WIDE" --cpu "$CPU" --wide-inventory \
  --output benchmarks/local/wide.json
python3.14 benchmarks/codon_runtime.py prepare --codon "$CODON" \
  --files --output "$CODON_FILES"
python3.14 benchmarks/codon_runtime.py compare --imre "$IMRE_TOOLS" \
  --codon "$CODON_FILES" --cpu "$CPU" --files --output benchmarks/local/files.json
python3.14 benchmarks/codon_structs.py --codon "$CODON" --cpu "$CPU" \
  --compiler target/release/imre --runtime "$RUNTIME" --clang clang-18 \
  --output benchmarks/local/layouts
```

The component mode adds the individual inventory, Base45, Luhn, and
telemetry matrices. First check all engines against each program's
oracle. Time the two native binaries in alternating order for each
validated case. The Codon build record contains hashes and exact patches.
The adapters remove an unsupported annotation, check alignment before
ordinary zip, split an exception tuple, propagate driver failures, and
implement checked bytes construction. These are successful-input tests.
Keep the large inventory values even though they exceed Codon's default
integer range. A separate `wide` run uses Codon's `Int[288]` for quantities
and their sums on the same `boundary-128` input. The largest total is
below 2²⁷¹. This variant preserves the count and row types, directory
contents, Imre executable and full report check. The original overflow
remains in the component results. The wide run includes CPython in all
six timing orders.

The file mode uses two more binaries named `manifest_planner` and
`record_pipeline`, built from each package's `__main__.py` with
`--module-root examples`. It reuses the original CLI validators,
including comparisons of all files and directories after every run.
The manifest matrix has valid and mixed requests for all three graph
shapes. The Codon port infers file types and checks the same internal
file handle as its standard library's open-state check. For the eight
callback cases, Codon infers callable types, uses a zero-fee method
for the gross amount and tests nonzero integers explicitly in `filter`.
Input parsing, callback composition, repetitions, report and checksum
checks remain in place. These timings belong to adapted applications.

The [layout runner](../codon_structs.py) maps Imre's frozen `@struct`
declaration to Codon's value `@tuple`. The same two fields, methods,
consumer code, workload sizes and arithmetic checks apply. Run the
original CPython shim as an additional control. Log whole-command wall
time, the sum of disjoint internal phases, and the individual phases.
The last-edit interval is already included in total edit time.

### Record reuse and list lengths

The [record runner](../codon_records.py) uses the exact workloads from
[the length counter](../list_length_profile.py) and
[the record counter](../record_reuse.py). Both native executables run
without the Imre-specific linker instrumentation. The scan takes three
paths. Its lists are distinct, share storage, or have a fresh private
destination. Rotation either drops each old pair or saves all 10,000.
CPython supplies the expected output for each invocation.

For the grid, use [the pinned upstream directory](https://github.com/derailed-dash/Advent-of-Code/tree/1e795c921cd9f824dba16df59eda61d9df33e8d7/src/AoC_2022/d08_treetop_tree_house).
The [generator](../record_reuse_scenic.py) verifies both file hashes.
The direct replay must print all 25 scores in the same order as the
upstream CPython scorer. The timed loop must print 1,500 times their sum.
The runner first tries the unmodified replay on Codon. This revision
rejects the frozen dataclass option. In that case compare both Codon's
immutable `@tuple` and its native `@dataclass` for the read-only point.
Only the import and declaration change. Both versions must validate,
and the faster median sets the comparison. The raw report keeps the
original build failure. All seven cases use fresh processes and every
permutation of their engines.

```sh
python3.14 benchmarks/codon_records.py --compiler target/release/imre --runtime "$RUNTIME" \
  --codon "$CODON" --clang clang-18 --cpu "$CPU" --samples 12 \
  --grid "$GRID/tree_house_grid.py" --sample "$GRID/input/sample_input.txt" \
  --output benchmarks/local/records
cp benchmarks/local/records/records.json benchmarks/local/records.json
```

## Streaming reductions

The stream runner also tries the original Ruff, PyPA installer and uv
application drivers with both compilers. It uses the same source staging
as the ordinary application suite and records the input hashes, Imre
binary hashes and Codon diagnostics in `application_probes`. These are
build checks only. A new successful Codon build requires a timing
comparison before the audit can pass. The adapted catalog and report
programs have independent validation and measurements.

Run the optional Codon comparison in the existing [application
harness](../applications/upstream.py). These are the two pinned stream
fixtures from the fork's [CI suite](../applications/README.md).
The Codon variant infers the file and iterator types and uses a string
projection for the diagnostic's JSON severity field. The report retains
the exact Codon source. A malformed input must still report the expected
exception and produce no stdout. Record the exit status separately because
Codon can abort after printing an uncaught exception.

```sh
python3.14 benchmarks/applications/upstream.py --compiler target/release/imre \
  --runtime "$RUNTIME" --codon-streams "$CODON" --samples 12 --cpu "$CPU" \
  --output benchmarks/local/reductions.json
```

## Checking timings

The [additional entry-point probe](probe.py) attempts unmodified HTTP,
ZIP, extension, Ruff, memory and stream programs. Use
`python3.14 benchmarks/codon_native/probe.py --codon "$CODON" --output benchmarks/local/probes.json`.
It stages the extension facade and the Ruff package next to their drivers
because Codon searches beside the importer for Python files. It records
build outcomes only. Include failures in the coverage notes and keep the
probe file out of the timing scorer.

[score.py](score.py) recomputes each median from the observations in the
supplied files. Use the suite names as filenames. Both JSON and gzipped
JSON work. For example, audit the two main commands above after copying
`apps/results.json` to `apps.json`.

```sh
cp benchmarks/local/apps/results.json benchmarks/local/apps.json
python3.14 benchmarks/codon_native/score.py benchmarks/local/apps.json \
  benchmarks/local/kernels.json --csv benchmarks/local/medians.csv
```

For a repeat run, add `--require-cases benchmarks/local/medians.csv` and
use a new path for `--csv`. Every previously timed suite, case and metric
must still have measurements. If a program starts failing to build or a
suite was omitted, the audit lists the missing rows and exits with an error.
New measurements can extend the comparison. A prior CSV checks coverage
only. Review any changes in source, inputs, affinity or flags separately.

For applications, kernels, open-source scripts, CLI latency, typed and
process memory reports, runtime programs, records and value layouts, the audit
also checks the recorded
permutation schedule against the number of observations for each engine.
The ratio is Codon time divided by Imre time. When two Codon variants
validate, the faster median sets the comparison for each metric. An equal
median or slower Imre result causes a nonzero exit status. The report
lists unavailable comparisons separately. Review those entries and the
set of input files before making a coverage claim. Only the CLI latency
comparison scores build times. Validation and memory consumption carry
no timing score.

The CSV also counts rounds where Imre beat the selected Codon build.
The `min_without_one_round` column shows the smallest speedup after
omitting each round in turn from every engine and choosing the faster
Codon median again. A `SENSITIVE` line marks a win that could turn into
a tie or a loss under that check. The score always includes all rounds.
This check measures sensitivity to one observation. It cannot establish
statistical significance or rule out interference across several rounds.
