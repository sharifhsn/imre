# Running the rewritten compiler

This is the first native path through the whole-program IR. Build the
compiler with Rust 1.101 on x86-64 Linux. Use Clang 18 (including its
standard headers), a system linker, GMP development headers and library,
and the Boehm collector ABI `libgc.so.1`. On Debian the latter two
packages are `libgmp-dev` and `libgc1`. Code with no managed values can
omit these dependencies. Output is a native executable linked against the
system libraries it uses. There is no interpreter or CPython extension ABI.

```sh
cargo build --profile edit --locked -p imre-compiler
imre=target/edit/imre
printf 'from sys import argv\nx = int(argv[1])\nprint(x*x)\n' > square.py
"$imre" plan square.py --dump
"$imre" run square.py -- 4294967296
"$imre" build square.py --emit-c square.c --emit-llvm square.ll -o square
./square 4294967296
"$imre" run square.py -C int-overflow=wrap64 -- 4294967296
```

The default prints 18446744073709551616. The explicitly relaxed run
prints 0. See the [integer contract](architecture.md) before changing
modes. Use `--clang PATH` or `IMRE_CLANG` to choose Clang.
`--plain-native` selects O0 and `--ubsan` adds Clang traps for undefined
behavior and out-of-range float casts. `--profile` keeps frame pointers and
line tables in the generated code. `IMRE_TIMINGS=1` reports microseconds
by stage. `IMRE_STAGES=directory` writes a functions.tsv mapping semantic
definitions to physical symbols. Optimizations can inline or eliminate a
symbol. Use the binary's own mapping and instruction addresses.

## What each command proves

* `inspect` parses a source file in ty and verifies semantic SSA even for
  unreachable functions. It reports pending constructs.
* `analyze` propagates facts, memory and effects through reachable code.
  An unresolved operation prevents a plan.
* `plan` verifies signatures, conversions, layouts and target bindings.
* `check` also expands the native implementation of every live instruction.
  It can still miss link errors and runtime failures.
* `build` and `run` additionally compile and link. For a supported program,
  compare the output, failure behavior and externally visible effects
  to an independent oracle. A successful compilation alone proves none
  of those.

## Implementation

The backend emits declarations in type dependency order, then functions
in stable program order. Function names and slot names use numeric IDs.
Strings use escaped byte literals. Calls consume already evaluated inputs
in the ordering selected by semantic binding, including keyword reordering
and saved defaults. Edge copies use a two-phase assignment so loop
rotations have parallel semantics. A single receiver can be carried as a
pointer. A nullable receiver uses a null pointer. Wider finite alternatives
carry a tag and one typed union payload. The conversion back to a concrete
alternative is checked. A language exception follows explicit unwind edges, including
from a suspended function. Only exceptions escaping the program entry
produce a terminal error.

A Python integer can use a plain signed word, or a full-width word and
optional immutable GMP payload when the range is unknown. Results fitting
the word interval demote. Signed wrapping uses unsigned residue operations
and bit-preserving copies. The default uses checked builtins before promotion.
Division handles zero and `INT64_MIN / -1` before the machine operation.
Large shifts test the count first. True division rounds from an exact
magnitude quotient, including subnormals. Equality and ordering with a
float avoid rounding the integer first. A range cursor stops when it
crosses the endpoint, including when the next step would overflow a word.

Scanned collector storage supports recursive, shared records without
retain/release traffic. Pointer-free list buffers and word sets can use
atomic storage. Integer tables keep occupancy separate from the key.
Initialization bits guard loads from potentially absent slots. The
collector is a conservative placement for this checkpoint. It cannot
implement observable finalizer timing or weak references on its own.
The native subset must exclude these until the lifetime model handles
them. The first backend uses a single module and direct native targets.
It does not yet implement arbitrary dynamic dispatch, all container
protocols, rich exception formatting or the complete standard library.
For example, decimal input currently supports ASCII digits. Floating point
printing uses round-trip precision search and still requires broad testing
on rounding boundaries. See [status](status.md) for compatibility results.

## Verification

```sh
cargo test --locked --profile edit -p imre-ir -p imre-analysis -p imre-layout -p imre-frontend -p imre-codegen -p imre-opt
python3.14 tests/rewrite/numeric_runtime.py --clang clang --sanitize
python3.14 tests/rewrite/native.py --compiler target/edit/imre --clang clang --ubsan
```

The first Python test compares primitives directly to CPython and a
residue oracle at O0, O3 and with sanitizer traps. It compares binary64
bits, including signed zero. The second compiles programs and checks
stdout, exception category and exit status. Word-mode outputs with
deliberate overflow have their own oracle. The tests also check dynamic
dependencies with `readelf`. Historical application suites remain separate.

### Conditional reuse across iterations

The solver keeps the instruction origins of possible external effects
in a sparse table. A write into the current allocation or its product
is initialization. Other writes require an independent proof. A replay
query uses the condensation order of the bound call graph, rejecting
recursion, unknown calls, identity observations, opaque changes, I/O
and externally advanced cursors. Direct private comprehension builders
and cursors are checked against the definition inside the region.
An allocation-site match alone could refer to a previous instance.

A range loop may reuse a scalar if each other input comes back
unchanged, every path to the scalar is independent of the position and
state, and only the final ordered add or subtract reads the accumulator.
The forwarding proof checks every incoming value including nested phi
cycles. Only single-entry outer components with one latch and no early
exit qualify. The first successful step computes the contribution, and
two new header parameters carry the contribution and a first-turn flag.
Each later step still consumes the cursor and executes the original
arithmetic. Zero turns evaluate no part of the body. A propagated
exception can still stop the first computation. The proof assumes a
single-threaded program with no asynchronous changes to Python state.
Local exceptional continuations and suspension disqualify the region.

The recovery compiler's `reductions/repeated.rs` guarded a prefix in
the source statement tree. The rewrite uses semantic dependencies and
effect origins before choosing representations. The same replay query
can be used by other transformations that preserve the first execution.
It is insufficient to justify speculative evaluation or sharing a fresh
object with observable identity.

### Builtin names and iterable consumers

Private module names resolve against a builtin only when their SSA
binding is unbound. Shared global reads take an optional outer operand
and select it on absence. Neither operation inserts a dictionary entry.
A deletion checks the actual binding. Imports and field reads keep
their own missing-name rules. Builtins are resolved from the same
catalog for direct references and `from builtins import ...`. Function
locals never consult this fallback. A polymorphic call keeps separate
result facts for native targets, with explicit TypeError arms for
provably non-callable alternatives. Mutable replacement of the builtins
namespace and general Python descriptor dispatch remain unsupported.

A resolved iterable consumer expands after evaluating its inputs and
before physical planning in both native modes. The continuation
parameter reuses the call's SSA identity. Processing a block in reverse
order preserves nested expressions without renumbering other calls.
Integer `sum` uses ordinary addition and the same policy as an explicit
loop. `any` and `all` stop at the first decisive item, leaving aliases of
the cursor at the correct position. Expansion requires one stable target
and no local exception handler. Each rewritten revision is verified and
solved again before use.

### Binary64 summation

The same expansion handles homogeneous floating-point sequences and
numeric inputs with a floating-point start. Following the
[CPython 3.14.5 implementation](https://github.com/python/cpython/blob/v3.14.5/Python/bltinmodule.c),
the IR carries high and residual components on loop edges. Magnitude
selects the order of the error calculation. An integer start is returned
unchanged if empty. Otherwise the first mixed addition precedes the
compensated loop. If the initial integer exceeds the signed word range,
the result is the ordinary ordered high part.

[PR 100426](https://github.com/python/cpython/pull/100426) explains why
only nonzero finite residuals can be added at the end. Adding a zero
could change the sign, and adding NaN could spoil an infinite result.
[PR 122236](https://github.com/python/cpython/pull/122236) documents
checked conversion of integer items during the float phase, including
overflow. Differential tests cover both cases, a boolean start, a
wide start, an exhausted iterator and partial cancellation. An explicit
wrap oracle distinguishes conversion of a wrapped zero from a Python
OverflowError. A mixed integer and float sequence starting in integer
mode and complex summation are still outside this expansion.

Invalid argument counts and keywords share the same binding checks
before and after specialization. Their TypeError occurs after evaluating
the operands. The native integration run at `debbf31be` passed 177
single-file and 22 package cases with UBSan. The floating expansion
passed a separate 17-case differential run and 102 scoped Rust tests.

## Sequence descriptors and native slices

Both a slice expression and a call to the built-in `slice` construct
a fixed three-field value. The syntax always uses the intrinsic,
including when a local shadows the builtin. Fields retain their logical
types until subscription. Reading `.start`, `.stop` or `.step`
does no conversion. The solver subscribes to the fields at each
consumer. If a second call supplies a different step, that can revoke
a contiguous-text proof. The physical verifier rejects a stale proof.

CPython [PR 144590](https://github.com/python/cpython/pull/144590)
discusses redundant type checks, index unpacking, omitted operands and
why the proposed extra interpreter operation was dropped.
[PR 132626](https://github.com/python/cpython/pull/132626) improved
specialization counts without a corresponding time improvement.
[PR 162785](https://github.com/python/cpython/pull/162785) raised the
question of how widely a small fixed-size replacement buffer would
help. Imre uses existing SSA values, a shared adjustment routine and
the solved element layouts. The fast path has no length cutoff.

- The tuple plan stores selected positions in source order of traversal.
  An unknown shape still requires another representation and produces
  a diagnostic. Named tuple fields remain on the source.
- Contiguous text produces a borrowed UTF-8 window with code point
  boundaries. A strided copy traverses at most twice and allocates its
  exact output size. The forward case has no dependency on that allocator.
- List reads produce independent headers and arrays of shallow references.
  Assignment to the same header snapshots input before resizing. Separate
  lists with matching representations can copy directly. Other supported
  iterables materialize before mutation. Extended assignments require
  matching cardinalities. Deletion compacts retained runs in source order
  and clears the unused tail so the collector can release discarded objects.

Under default semantics an enormous index saturates only at consumption.
Under wrap64 the raw operands have already wrapped. Avoid negating the
minimum word by clipping the stride as in
[CPython 3.14.5](https://github.com/python/cpython/blob/v3.14.5/Objects/sliceobject.c#L217-L295).
An omitted negative stop differs from `-1`. Zero step is checked before
converting the endpoints. Custom `__index__`, general range slicing,
dynamic tuple shapes, and arbitrary user subscript methods remain open.

Use `--jobs 2` on `tests/rewrite/native.py` to run independent programs
concurrently. Each case gets an isolated source tree, compares with the
reference and runs its policies and optimization levels in the original
order. Completed temporary directories are freed as jobs finish.

This integration run passed 228 single-file cases and 22 package
cases with UBSan. The first run caught an annotated builtin fallback
losing its target. Forwarding and binding a method now have separate
verified operations. A focused run with AddressSanitizer also passed
seven cases covering read, replacement, deletion, Unicode and huge
bounds. The system collector itself was not instrumented.

## Bytes and sequence construction

A byte value and a UTF-8 string use the same two-word immutable span
ABI with distinct logical and physical types. Joins and repetition
preserve the operand kind. Scalar byte indexing and iteration zero
extend to a word. Slices of stride one borrow the backing allocation.
A strided byte result needs one exact-size atomic allocation for two
or more items. Length, ordering, membership, homogeneous table keys and
bound prefix/suffix tests preserve embedded NUL and arbitrary bytes.
Binary-only quoting needs no Unicode printable table.

List and set construction, list extension and byte packing share typed
source traversal. Fixed-length lists, tuples, ranges and byte strings
fill known-size outputs directly where possible. Stateful cursors
consume in order, stop at invalid items and use growing storage when
the final count is unknown. List self-extension retains the original
length. Byte counts check the CPython 3.14 LP64 header limit before
allocation. Element values must be in 0 through 255 in either integer
mode. Word mode applies its usual conversion first. Explicit encodings,
the complete buffer protocol, `__bytes__`, observable byte identity and
custom index conversion remain outside this subset.

Validation against CPython 3.14.5 used 288 single-file cases and
22 package cases at O0 and O3 with UBSan in both policies. Nine targeted
ASan plus UBSan cases include all 256 octets and an additional matrix
of 363 source and bound combinations, each checked with five needles
and four slice strides. The native arithmetic suite again passed 5,646
pairs with 33 checks at O0, O3 and UBSan. The Rust suites passed 117
tests and strict Clippy. Sanitizers instrument generated code. They do
not cover the prebuilt collector internals.

### Finite binary64 conversions

The float alternative has its own enclosure, independent of the integer
interval on a mixed value. It is either two finite, inclusive binary64
endpoints or unknown, which admits NaNs and both infinities. Signed zeros
are equivalent only for this proof. Convert an integer endpoint to
binary64 before arithmetic. In particular the largest signed word becomes
positive 2^63. A 53-bit draw divided by 2^53 is at most the binary64
predecessor of 1. Round every individual addition, subtraction,
multiplication and eligible division separately, with contraction
disabled. Drop the proof on a nonfinite result, a denominator interval
containing zero or an unmodeled operation. Integer true division can
round an exact rational in a single step and does not use this transfer.

Only a sole float operand with an enclosure in [-2^63, 2^63) justifies
`Truncate`. Both the physical verifier and the solver enforce the source
bound. Selecting wrapping semantics supplies no proof about the float.
Without a proof, test finiteness and use the ordinary checked conversion
or explicit low-word conversion. The numerical domain cannot justify
changing the order of operations or a sign-sensitive float optimization.

[LLVM 256354](https://github.com/llvm/llvm-project/pull/256354) illustrates
how combining a scale and a conversion can bypass an intermediate
infinity. [Julia 64607](https://github.com/JuliaLang/julia/pull/64607)
tests numerical boundaries against independent reference results.
`imre-analysis/tests/numeric.rs` checks corners, subnormals and interior
samples. The whole-program tests corrupt a conversion proof and require
rejection, including in wrap64. Native tests compare CPython and the
independent wrapping answers, including NaN and infinity exceptions.

## Mapping order, projection and cursor lifetime

A dictionary with only scalar probes stores its payload in hash slots.
Key iteration or a live view requests insertion order on the abstract
receiver. Layout selection merges this demand across the same alias
groups that choose key and payload storage. The ordered layout uses
one-based bucket indices and a packed prefix of entries. Replacement
updates just the payload. Growth rebuilds the index without moving the
logical position of an existing key. Clear releases the old storage.
An empty dictionary can have no entries or buckets allocated.

A view subscribes to the original mapping, including writes through
aliases and across calls. A keys or values projection uses the existing
element domain. An items projection constructs a typed pair at a
separate product site. No projection copies the table. A new view needs
a separate allocation only if its identity can escape observation
analysis. A cursor retains the mapping, snapshots its size and owns its
position. Advancing checks for a size change even after yielding the last
item. Failure sticks, and reaching the end releases the source so later
mutation cannot restart the cursor. Direct loops, product adapters and
materializing consumers use the same entry selection logic.

The zero-length fact used to omit impossible projections is scoped to
mapping cursors. Applying that rule to all iterables broke the
`stream-negative` differential case. With no normal result for an
out-of-range first element, the current solver still needs the induction
body to supply the result type for subsequent expressions. The eventual
general solution needs to distinguish absence of a normal continuation
from an unsatisfied type dependency.

Individual dictionary deletions, the associated order holes and
mutation checks, reverse iteration and full set operations on views
remain outside this implementation.

## Bounds at physical selection

For a stable list all allocation alternatives have a length cell and no
unknown effect or possible resize. The shared exposure summary includes
writes through other parameters, calls, captures and stored references.
Replacing individual items alone preserves shape. Element reads and
writes use the length lower bound over **every** possible receiver. If
the minimum is `n`, any integer interval inside `[-n,n)` is safe.
Positive indices can be used directly. A strictly negative interval
uses the actual length of the selected object. A mixed interval needs
one sign test. Adding a negative word to a nonnegative length cannot
overflow. Unknown or wider intervals keep the checked path, including
arbitrary precision conversion. Unpacking needs a singleton length
equal to the arity. A minimum by itself does not suffice.

The physical verifier replays these queries against the solved revision
and checks native scalar operands before allowing a direct offset. Tests
change a signed decision to a forward one and forge an exact size across
a resizing call. Both corrupt plans must fail verification. This costing
rule is identical in Python and wrap64. Wrapping an integer supplies no
evidence of a valid index.

## Inline storage for stable lists

Shape belongs to the physical list type. Select a headerless array only
if all members of the alias group are nonempty literals of the same
proven length. Require a known LP64 element width and a payload of at
most 512 bytes. Empty lists, differing sizes, uncertain writers and
builders retain the resizable layout. A consumer can take the same
list through a field, parameter, iterator or nested container.

The array remains addressable. Identity, item replacement and interior
aliases survive escaping into another allocation. The lifetime proof
still decides among function-local storage, caller-owned storage and a
managed object. An escaping pointer-free literal needs one atomic
allocation. Managed references use scanned storage. Static length
does not justify moving an escaping object to the stack. The verifier
checks every inline definition and the lengths of typed aliases. The
whole-program tests substitute a shorter physical array for a longer
literal and require rejection.

### Exceptional powers

[CPython 3.14.5 float_pow](https://github.com/python/cpython/blob/v3.14.5/Objects/floatobject.c#L720-L850)
distinguishes a negative finite exponent from negative infinity.
For example, `0.0 ** -inf` returns positive infinity. The earlier
zero test incorrectly raised an exception. On the supported binary64
libm target an ordinary call returns a nonfinite value on a pole, domain
error or overflow. Test the result first. Only the cold path inspects
both arguments, preserving nonfinite inputs, signed zero and the finite
zero-to-negative error. Negative bases with nonintegral finite exponents
still require a complex result outside today's supported model.

[Julia 20637](https://github.com/JuliaLang/julia/pull/20637) discusses
the implications of specializing literal powers.
[Julia 56875](https://github.com/JuliaLang/julia/pull/56875) records
portability concerns when changing math libraries. The native target
retains the same libm algorithm at runtime. No algebraic approximation,
reassociation or math errno check is used. A target lacking the pole
behavior needs a different rule.

## Native protected regions

The SSA builder attaches a handler to each potentially throwing
instruction in a protected region. Unobserved local names need no
handler parameters. A small edit history supplies the last **prior**
definition of each demanded name. The graph verifier rejects an
instruction result on its own error edge. Logical `Raise` now carries
its local continuation when one exists. Assertions use the same path
and evaluate the message only on failure. The assertion class is
independent of a shadowed global name.

The solver can omit an edge for an infallible scalar truth operation
or a definitely bound local. A call retains its edge even if its only
failure effect comes from the callee. Physical verification checks
the omitted edge proof, handler payload type and filter result. A
closed set of builtin exception classes shares a hierarchy across
lookup, explicit construction and matching. Clause expressions run
in order, with tuple validation before the first match. The caught
value is a fixed record with class name, length-bearing detail and a
per-creation identity. Copies preserve that identity. Unsupported
user hierarchies and multiple arguments require further work. This
does not yet reproduce Python traceback objects, all diagnostic
strings, dynamic argument formatting or exception groups.

A direct local raise transfers control without an unwinder. Only live
native catches require Clang GNU++20 with exceptions and libstdc++.
There are no jump buffers. Calls outside a local region unwind through
their callers. Scratch diagnostics must outlive stack unwinding.
With numeric conversion handlers, invalid integer formatting writes an
owned span instead of sending the exception directly to stderr. Dead
handler programs and programs with only local jumps still compile
as GNU C11. The debug source output uses the selected dialect. The
`#define IM_HANDLERS 1` line identifies a native-unwind translation.

### Two distinct exception dependencies

An exception continuation tells the compiler **where a new failure goes**.
The handled exception is **what the program can read right now**. They
can differ. For example, in an inner try within an outer handler, a
helper reading `sys.exception()` sees the outer value even if a new
failure would enter an inner handler.

A sparse sorted table supplies the lexical value at explicit and implicit
calls. The verifier checks its definition, type, dominance and use.
A scoped expansion carries the same input and clones the original
exceptional edge with its pre-operation values for each new failure
point. Thus expanding `all(xs)` and then an element's `__bool__` method
retains the two dependencies through both rewrites. The same applies to
string conversion and formatting, including a hook that raises.

A bare re-raise or `sys.exception()` lacking a lexical handler reads an
ambient input. Only an observer and callers that must forward this input
receive an additional native argument. Closing ordinary effects over
recursive components alone would overestimate demand. A lexical binding
on a call edge cuts propagation there, even within a recursive component.
The physical verifier rejects a call that cannot supply a demanded
argument. Callers pass the address of a live stack value synchronously.
Exception values returned to the program are copies preserving identity.
Suspended calls require storage with an independent lifetime.

## Logical classes and conditional metadata

The kind of a value, the class object returned by `type(x)` and the
representation of either one are distinct. A Python int uses one class
token with word, checked, wide and wrapping layouts. A bool has a
different token but passes an int subclass check. A user record returns
the actual class token, regardless of the class defining an inherited
method. A singleton class is statically represented. A choice among
classes needs a tag. A caught error already has a class name, so its
class value can carry the name span without a class dictionary.

`Hierarchy::check` is shared by interpretation of semantic IR, predicate
refinement and native code generation. It uses the same C3 order as
method lookup. `type(x) is T` tests exact identity and `isinstance(x,T)`
admits subclasses. The solver looks at the callable binding, including
aliases and shadowing. Refine only the tested SSA value and its local
aliases. A second field or global read may observe a mutation. A
classinfo tuple evaluates all its expressions before the call but stops
checking after the first match. If the bounded static search runs out
of evidence, preserve the runtime checks and both possible outcomes.
This differs from an exception handler tuple, which validates all the
types before matching. The current closed hierarchy excludes custom
metaclass tests, virtual subclasses and general descriptor overrides.

An empty `object()` is a distinct identity, without fields. An alias
group that never exposes identity or stores a reference can omit the
serial number. This case requires no object allocation. `Ellipsis` and
`NotImplemented` are singleton tokens. The spelling `...` continues to
produce Ellipsis when its builtin name is shadowed. Truth conversion of
NotImplemented raises TypeError on the target Python 3.14 semantics.

A cursor's Python class depends on its source, even when its item layout
is shared. The solver records the class alternatives at observed origins
only. An ASCII test can read the original immutable text when necessary.
A range cursor updates its start in place, so a late observation must see
a decision made before the first step. Reserve one flag for the ambiguous
observed case. The constructor considers all three arguments, the length
and CPython's conservative last-step overflow condition. The ordinary
one-argument word range has a statically known class.

A set cursor scans occupied buckets and also visits the zero side bit
of a packed set. Construction checks no elements. Each step checks the
initial size and exhaustion is permanent. Conversion to a list uses
the same occupied-key primitive. Set order is unspecified and need not
match a particular CPython hash seed or table layout.

### Names and paths

ty supplies the path for each function, lambda and class. The frontend
interns the path once per spelling and keeps the short class name for
binding. A specialized function refers back to its lexical definition.
A bound method takes its name from the function, even if bound on a
subclass. A source file identifies its module. The main file uses
`__main__`. No instance or closure gets additional fields for
`__name__`, `__module__` or `__qualname__`. A class choice uses its
existing selector. A caught exception can supply a name at runtime.

A qualified name describes a definition site. Re-executed class bodies,
writable metadata, custom `__class__` descriptors and changes to a
module's own name need further modeling. A body that explicitly replaces
intrinsic class metadata currently fails layout. User functions and
methods, builtin classes and source classes support lexical observations.
A runtime class reference can be printed without a generic object model.

### Executing class bodies

The runtime binding iterator in ty distinguishes local, class-local,
global, resolved enclosing and invalid nonlocal names. Capture discovery
and the nested module dependency query use the same classification.
Imre keys a class-local SSA variable by the lexical class scope and the
interned name. The surrounding body still owns the exception stack,
cells and branch graph. A write in a nested class cannot leak into the
enclosing class. Loops and handlers work through the same edge arguments
used elsewhere.

A missing class-local read takes a lazy fallback edge to the module and
then builtins. Deletion checks only the class entry. A normal expression
assigned in the current block needs no fallback test. A block parameter
may carry the missing sentinel, so test that alternative before
projecting a value. On successful definition, publish the present values
into the class slots. A possibly absent binding needs a presence flag
and must allow inherited lookup. An always absent entry with no later
writes needs no storage. The verifier checks each possible payload and
requires presence tracking for a missing alternative.

For an instance lookup through a class, each possible function becomes
a bound method with the actual receiver and the selected closure
environment. Other alternatives retain their original representation.
A function stored on the instance itself remains unbound. Tuple
presentation recurses through the physical fields, enabling nested
text and byte quoting only if a live formatting operation requires it.

A class definition still needs a single execution proof. The static
member order is the first syntactic binding order. Observing a dynamic
namespace dictionary, custom metaclass preparation, class creation
keywords, annotation evaluation and user descriptors require additional
semantics.

## Relations on completed SSA facts

Each live frame has one origin map for successful local reads and SSA
copies. An origin distinguishes values, including different reads of
mutable memory at different instructions. Facts on a projected edge
remain local. A successful operation can tighten the interval of a later
copy only if control flow establishes that the operation has completed.
The same narrowed solve that handles loop bounds consumes the results.
Keep up to sixteen witnesses per origin. These include the domains of
integer factorial, square root, logarithm and shifts, plus the signed
bounds implied by successful list reads and writes.

To remove a forward list check, require a nonnegative native key and a
stable length across all alternatives. Try to discharge the mathematical
inequality `key + 1 <= len(receiver)`. Reduce it through additions of
constants and values produced by successful range steps. Ascending ranges
exclude their stop. Descending ranges include their start. A fresh list
repetition with a provably nonempty source has at least as many elements
as its count. A length query must refer to the same receiver. Stop after
32 steps or on uncertainty. To narrow the key at its definition using
the extent of a created list, require the list to dominate that point.
The physical verifier repeats the proof before permitting direct access.

## Conditional word updates

The physical plan may execute the same-address update arm on either
outcome of a boolean branch. A `StoreChoice` stores the old word on a
miss. The branch test and a read of that exact element have already
executed. Require a private arm, identical projected arguments and
unchanged physical types and facts. The arm ends in one forward store
into a native word list. Other allowed work consists of small integer
operations without failure or side effects and reads of that same
element. Conversion, exception edges, calls with effects, different
indices and stronger assumptions on the taken path disqualify the
choice. The source branch remains intact in semantic SSA.

Recompute choices when verifying the plan. An entry is meaningful only
for this body revision and policy. Replacing a skipped write with a write
of the same value relies on the current single-threaded private native
storage model. This rule cannot be applied to externally observable
writes, atomic storage, user-defined item protocols or shared-memory
parallel operations.

## Synchronous generator functions

The fork's `ty_python_core` index classifies callable scopes, including
lambdas. A yield in dead code still makes a generator. A yield in a
default belongs to the enclosing execution. An optimizer removing all
suspensions cannot turn a lazy factory into an eager function.

Binding obeys ordinary call semantics. The factory snapshots the input
environment and parameters. A cursor has a state word and a union of
mutually exclusive states. State zero is the unstarted input. Each
live suspension has its own typed struct. Two reserved states detect
reentrancy and remember exhaustion. A backwards SSA walk starts from
uses, stops at definitions, includes edge arguments, implicit handler
operands and exceptional snapshots, and records only values live across
a suspension. Saved references are lifetime roots. Moving fields back
to stack locals clears the inactive storage, including larger states.
The plan verifier recomputes the saved sets and checks the types.

The solver records binding and consumption separately. Allocating a
generator establishes a call signature. Actual steps, including steps
through zip and enumerate, carry the current caller's exception context
to producers that need it. A lexical handler surviving suspension
takes precedence. Producer versions have separate send, yield and
return facts. The send cell starts with None. Only observed sends add
more alternatives. `analyze --dump` shows resumption dependencies and
`plan --dump` shows the saved SSA values.

Each version has one native resume routine. A loop receives a ready
flag and a typed item. Exhaustion is an ordinary branch. A distinct
completion channel can carry the return value. Injected exceptions use
the throw or close edge of the suspended yield. The two continuations
enter the same lexical unwind machinery used by raise. An escaping
user StopIteration becomes RuntimeError. A close that yields raises
RuntimeError and leaves the generator suspended. An explicit return
during close can supply a value as in Python 3.13 and later.

This checkpoint supports synchronous functions and lambdas, iteration,
next with and without defaults, bound methods, send, single-argument
throw with a supported exception class or instance, and explicit close.
Consumers must exhaust or close a generator when cleanup matters.
Collection of an abandoned frame does not deterministically run finally
clauses. General exception attributes (including StopIteration.value),
traceback preservation, arbitrary generator introspection, asynchronous
execution and open sets of factory targets remain outside this subset.
Observable exception text for supported scalar and tuple returns is
covered separately from typed inter-generator completion.

## Comprehensions and frame ownership

All four synchronous forms share the same loop, filtering and target
assignment machinery. The leftmost expression and iter() execute in the
enclosing frame. List, set and dict bodies inline, with separate SSA
bindings keyed by ty scope. Throwing out of a comprehension cannot
overwrite the containing local. Dictionary keys precede their values.
A generator expression takes one hidden cursor argument. Its remaining
clauses, filters and result expression run lazily. Captured names are
cells only across independent runtime frames.

The solver uses allocation origins and the verifier's sole-user graph to
recognize a private generator passed immediately through iter() into a
consuming frame. The caller must have a single transfer, the frame must
save its input at every suspension and the source must be an unbound
temporary. A borrowed iterator remains open. When a private producer
survives a failure, the exception retains its release until handler exit
or suppression. A re-raise carries it forward. Only programs with proven
transfers include the extra exception field and release callbacks.

This covers the outermost direct temporary. Nested loop iterators,
arbitrary returned aliases, abandoned frames and user retention of
exceptions or tracebacks need more lifetime evidence. A hook replacing
sys.unraisablehook is outside the supported subset. Async iteration and
unpacking comprehensions remain unsupported.

## Delegation and exhaustion

A `yield from` expression obtains its cursor once. It has one logical
suspension shared by the send and throw paths. Each drive produces an
item or a completion. The SSA verifier checks that each projection
follows the appropriate edge of a readiness test on the same step.
This permits the two payloads to overlap in storage. An ordinary
loop or a delegation with unit completion pays for just the ready bit
and item. Actual returns can have a different representation from
both sent and yielded values.

When a generator has no reachable yield, its item slot is erased.
A real `yield None` has a live unit slot. Readiness starts with
the exhausted branch for an ungrounded generator item and subscribes
to producers. The first published item admits the success edge.
The verifier checks erased channels against live suspensions. An
exhausted step still executes effects and may return a value or fail.

A child may handle a thrown exception by yielding again, returning or
raising. Throwing GeneratorExit performs a plain close of the child
first and then raises the original exception inside the parent.
Closing an ordinary native sequence cursor is a no-op. An explicit
non-None send to it reports its actual iterator class. Invalid throw
arguments are rejected before changing the suspended state.

Lists of supported scalar, tuple, list and finite variant elements use
the same presentation path for print, str, repr, ascii and formatting.
A checked byte writer is included only for reachable formatting of a
variable-length sequence. Arbitrary hooks inside containers, recursive
container repr and lazy finalization on abandonment are still open.

## Local native object cache

An opt-in Linux cache can shorten repeated development builds that use
a direct Clang driver. Select a trusted directory on a local filesystem.

```sh
export IMRE_CACHE_DIR="$HOME/.cache/imre"
IMRE_TIMINGS=1 target/edit/imre build example.py
IMRE_TIMINGS=1 target/edit/imre build example.py
target/edit/imre build example.py --no-cache
```

`--cache-dir DIR` overrides the environment. `--no-cache` takes
precedence over both. Without a directory the compiler uses the direct
driver. A hit saves only object compilation. Every invocation resolves
imports, runs analysis and verification, generates the native translation
and links current libraries. Requested LLVM IR and source maps are fresh.
This keeps negative import searches, policy checks and linker behavior
observable. Profiling builds keep line tables and version information and
omit the transient command string in the producer field.

The key hashes the native bytes (including runtime support), policy,
working directory, arguments, driver expansion, library list and
preprocessed content. The compiler executable and its loaded library
files are content-hashed. Their combined digest is memoized against
the resolved paths, device, inode, size and nanosecond modification
and change times. A miss rechecks the key before publication. A cache
hit verifies a checksum covering the key and the object. Shell wrappers,
unrecognized driver configurations, failed probes and inconsistent
artifacts use the ordinary path. Keep the toolchain and system headers
stable during a build, just as for a direct compilation.

The private `imre-native-v1` subdirectory holds up to 256 MiB of entries.
Objects larger than 64 MiB bypass storage. Publication and eviction share
a short lock. A recent hit refreshes an entry's modification time.
Checksums detect damage and accidental substitution. Anyone able to
write arbitrary cache contents must be trusted to supply executable code.
Use `IMRE_TIMINGS=1` to see hit, miss or bypass, lookup, compilation,
publication and fresh link times.

```sh
cargo test --locked --profile edit -p imre-native
python3.14 tests/rewrite/native_cache.py --compiler target/edit/imre --clang clang
```

## Higher-order cursors

A map constructor evaluates the arguments, tests `strict` once and calls
`iter` on the sources in order. Re-iterating a cursor preserves its identity
and position. The resulting SSA operation names a verified application
function with one positional input per lane plus the callback itself. Its
body is an ordinary call, with the same default binding, closure, method,
class, variant and exception machinery used elsewhere. A singleton
callback can have no payload. Constant strictness needs no stored flag.

The solver records captures at construction. It publishes input facts to
the application on consumption and only when all lanes can supply an item.
It subscribes to later writes even for an initially empty list. Resume
edges propagate transitive effects and the current exception from the
consumer. This matters for both delayed mutation and `sys.exception()`.
An erased result channel is distinct from a callback returning `None`.
The physical verifier checks arity, all lane and callback conversions,
strictness, and the result ABI.

Advance pulls each cursor once in order. A failed callback consumes that
row and leaves the map resumable. A separate transitive effect covers
possible StopIteration, including arbitrary user raises. Only callbacks
with this capability need the selective catch. Bare `next` and a bound
`__next__` preserve the error. Loops and `next` with a default consume it.
Direct consumers mark generator completions observable through non-strict
maps, zip and enumerate, including nested adapters. Strict mode instead consumes exhaustion and
probes later lanes only if the first ended, stopping at the first excess.
Generator-only methods remain restricted to actual generator frames.

Current limits include open-ended call targets, arbitrary user-defined
iterator protocols, mutations of the exception's own attributes and
`BaseException.args`.

## Caller-owned record regions

A recursive builder that returns a fresh homogeneous graph to a
nonrecursive caller can use a typed region. A lifetime belongs to a
**dynamic invocation** of the outside caller. Multiple roots may live
at once. Calls within the builder component forward one hidden argument.
The containing function can be called repeatedly. Every root has a
distinct address for its whole lifetime.

1. Share the allocation-to-initializer index with definite presence.
   All allocations of a class must have known initializers and reside
   in the same recursive component. Every entry must be direct, with
   known binding and result provenance. Reject a resumption entry,
   an owner in a loop or recursive group, and suspended functions.
2. Follow inverse points-to edges through tuple components, including
   nested tuples, parameters and return values. Refuse publication,
   opaque observations, identity requests, captured references and
   unknown provenance. A test against None observes only the tag.
   Reject any graph passed *into* the producer component.
3. Only constructors, with a proved fresh receiver, may write a
   graph link. Ordinary scalar mutation is possible. Invoking the
   initializer on an existing object invalidates the proof. This
   matters when nested calls to an owner use the very same sites.
4. Select physical storage only for same-class links and untraced
   scalars. A heap-capable Python integer, a string or another graph
   can reference collector-owned storage. An untraced slab cannot
   keep it alive. Check the final physical slots separately from the
   semantic lifetime. Reserve up to 1 KiB for the first block and
   24 bytes for its header within the existing 4 KiB frame budget.
   Grow by up to 256 records per slab. Check the LP64 size bounds
   in the generated translation unit.
5. Reconstruct and verify the certificate before emission. Check the
   allocating instructions and all calls carrying the hidden argument.
   The first block is automatic storage. Subsequent blocks use malloc,
   with stable addresses and per-record initialization. A Clang cleanup
   attached to the owning scope walks the slab list on any return,
   including a C++ unwind to an outer Python handler. A caught error
   inside the owner leaves the region valid until that owner exits.

Inspect the proof with `imre plan FILE --dump`. Each region row lists
the owner and producer function IDs, allocation roots, call edges,
stride bound and capacities. Managed allocation remains available
whenever any of these obligations fails. This is a conservative subset
of recursive graphs. In particular, cycles formed by later mutation
and heterogeneous graphs with externally managed fields need a separate
proof of retention and tracing.

## Successful scalar calls

`Replay::keys` answers a stronger question than loop invariance. Every
later call can have unrelated user code between it and the earlier call.
The parameter list, default bindings, memory effects and body must prove
that the result depends only on the selected values. Dependence on a
mutable global, an imported record, captured state, a handler, user I/O
or a live identity precludes reuse. A function may construct, read and
update its own private records. It must return an integer or boolean.

* Process the bound call graph in dependency order. Summarize each
  recursive component as a unit. Internal edges require every actual
  operand. If any member fails, no member or caller can use its summary.
* Propagate demanded arguments back along the actual bindings. Include
  control-flow operands, all inputs of potentially failing expressions
  and both sides of a join. Even unused arithmetic can raise. Track
  exact tuple unpacking, constant indices and field projections as
  individual components across copies and live block parameters.
* The current cost rule requires transitive recursion, a repeating
  site and one to four scalar key components. Verify the physical
  source and result representations against the proof. Only direct
  calls in a control-flow cycle and complete cursor applications get
  storage. `imre plan FILE --dump` shows the selected sites and keys.
* Keep one previous key and result in the calling activation or cursor.
  Charge any added automatic storage to the frame budget. Consume every
  input and evaluate every actual expression before testing the key.
  No generator frame holds a direct-call entry across suspension.
  Every cursor owns its own entry, shared by aliases of that cursor.
  A failing evaluation never publishes a result. Arbitrary-precision
  keys bypass the lookup and wide results bypass publication. The cache
  contains only machine words and a validity bit, with no heap pointers.

The proof targets the supported synchronous runtime. Recursion limits
that can change between calls, tracing and asynchronous Python callbacks
are outside that model.

## Function descriptors

The `ty_python_algorithms::descriptor` rules in the flat Ruff checkout
are also used by ty's callable and implicit class attribute analysis.
The binder accepts an instance and a lazy owner query. It preserves the
original function on class access, supplies an instance for an ordinary
bound method, strips a static wrapper and supplies the access class for
a class method. The implementation's defining class can differ from that
access class.

Imre models raw `staticmethod` and `classmethod` objects as distinct
values. Constructor lookup and decorator execution use ordinary bindings,
so aliases and shadowing matter. Only plain functions at class creation
receive implicit wrappers for `__new__`, `__init_subclass__` and
`__class_getitem__`. A subsequent write to a class applies no implicit
wrapper. A function stored in an instance passes through unchanged.

1. The solver reads the class path and applies `FunctionView` once to
   each original alternative. It retains the instance roots for bound
   methods. Explicit `__func__`, `__self__` and wrapper
   `__wrapped__` projections use the same logical targets.
2. A class-bound target carries its owner as a class ID. Its payload is
   just the function environment, erased when empty. An instance method
   retains its receiver and, when necessary, the environment. No
   per-access allocation is required. The verifier and backend share
   the payload projection in `Types::binding`.
3. Each alternative binds independently, including defaults, nested
   environments, variadic inputs and the implicit receiver. An invalid
   signature in a finite set takes a native TypeError edge after
   argument evaluation. A single unhandled invalid signature still
   produces a static diagnostic. A miss on a supported descriptor
   attribute raises AttributeError, with missing method attributes
   delegated to the function.

The wrappers currently require a known set of Python functions. A
callable instance wrapped by `classmethod`, mutable function dictionaries,
custom metaclass lookup and general identity of a freshly created bound
method require more capabilities. Supporting the implicit wrapper for
`__new__` does not authorize bypassing a custom allocator during a
constructor call. The existing construction checks still apply.

## Property descriptors

Construction is a regular call with evaluated arguments. A definition
is interned by construction site. The three logical slots hold the
getter, setter and deleter. A bound editor such as `p.setter` captures
the descriptor. Invoking the editor creates an independent definition,
retains the other functions and preserves any closed-over cells. The
selected representation is empty for three closed targets and a typed
aggregate for captured environments.

A property is a data descriptor even if one or more accessors are
absent. Class lookup returns the descriptor. For an instance, use the
resolved class slot with its inheritance and presence proof. Each
guarded receiver arm selects the raw function using `Getter`, `Setter`
or `Deleter`, then invokes it with the instance explicitly. These three
opcodes keep the header within eight bytes. The call retains the
lexical exception context and ordinary evaluated argument order.
A missing accessor raises AttributeError at the projection. Analysis
runs again, so effects, mutation, exception edges and call bindings
come from the executed body. Physical lowering rejects a remaining
implicit property access that would bypass the descriptor.

Property names illustrate demand-driven state. The name can be
observed explicitly or in a missing-accessor error. A class publishes
the final values of its members. Publishing a descriptor records its
name, including through an alias held elsewhere. Editing a descriptor
copies just the last explicit name at that point. Without one, the
getter supplies its own name. Propagate demand backwards along copies,
then propagate possible explicit names forward. Unobserved names need
no runtime state. A single-visit site can use one static label.
Repeated, separately published descriptors share a typed name cell
only with their own aliases. A second object from the same source
site receives a fresh cell.

The current model requires stable Python-function targets or absent
accessors. Custom descriptors, dynamic mutation of `__name__`,
reflection on `__doc__`, replacement of a live descriptor, arbitrary
class namespace ordering after deletion and re-insertion, and
`__getattr__` recovery from a failing getter need further work.

## Conditional global lookup

The ty index returns the names that nested scopes reference and the
smaller set that nested scopes can write. Both sets participate in
incremental equality. Only a private script can fold a builtin when
the name has no binding in the module and no possible nested write.
A visible module can receive new attributes through aliases, even
without a lexical definition. Its builtin remains a fallback. The
source solver subscribes to the module slot and physical selection
forwards the builtin directly if the closed program never supplies
a value.

Conversely a global store that dominates a lookup on the successful
path excludes the fallback when no supported operation can delete
the name. Exclude direct global deletions and possible attribute
deletions through module aliases before applying that proof. The
rewrite keeps the actual load, including its exceptional edge.
Callbacks can still change the binding. A script that can replace
importer-supplied metadata receives the original values before its
first statement.

## Normal returns and observed exhaustion

All structural returns of an ordinary function must originate at the
same formal to establish a return relation. Checked SSA reads and
single-origin loops preserve it. A second origin on any edge prevents
the proof even if that edge has not executed yet. Constructors and
generator creation have different contracts. Only a supplied SSA value
can be projected back into its caller. The call still runs, including
writes, failures, unwinding and nontermination.

The stronger payload erasure proof requires that every use transports
the same value through checked reads, edges and returns. An actual
consumer, implicit input, default or deferred map callback disables
erasure. If the formal has widened beyond the finite domain, omit its
specialization key and use the empty ABI for the formal, its copies and
the result. The caller still has the original argument available on
the success edge.

Explicit `next` without a default, `__next__`, `send` and `throw`
can expose a completed generator. The solver follows nested cursor lanes
with an exposure bit and visits each pair at most once. A strict map
swallows exhaustion of an input during its length check. Its own
callback can still raise a visible `StopIteration`. A read of
`exception.value` requests a bounded type for the participating payloads
and registers escape effects on their roots. The shared type is an
analysis fact. Each exception stores its own value. Repeated exhaustion
produces None. A different exception raises AttributeError. When no
such value is read, the exception ABI omits its payload pointer and the
compiler emits neither capture nor lookup helpers.

### Typed completion through adapters

A `yield from` expression can finish with the first exhausted lane's
value. The frontend requests the completion projection only for a value
context. A `yield from` statement still performs all iteration and effects.
The solver follows one graph of lanes with three possible actions on
exhaustion. Discard it, raise it to the caller, or complete a particular
adapter. A visited pair includes both the cursor and that action.
Strict mapping consumes exhaustion of an input. A callback can still
raise StopIteration itself.

An observed adapter has a separate terminal slot keyed by allocation
site. Normal generator returns feed it directly. The call and resume
graph identifies callbacks which may raise StopIteration at quiescence.
Publishing a newly possible exception value wakes its consumers again.
A generator returning a record through zip or enumerate needs no text
formatter or synthesized exception to reach the delegating frame.

The physical plan enumerates demanded pairs of cursor and destination
type, checks each conversion, and stops at strict boundaries. One typed
helper per pair receives a pointer to a local destination initialized to
None. Exhaustion updates only that destination, while a yielded item
uses the ordinary step ABI. Already exhausted lanes leave None in place.
Repeated drives, callback failures and mutable returns use the same
cursor. The result can cross a suspension like any other live SSA value.

## Function data and module docstrings

ty finds a declaration's leading literal in the flat syntax arena and
supplies the value after CPython's tab and indentation rules. The IR
stores a sparse mapping from source function to interned text. A
specialized version refers back to the same definition. A plain read
of a function's source documentation emits a text constant or None.
Module documentation is a normal global. Deletion can expose
`builtins.__doc__` through name lookup. Attribute lookup on the module
itself has no such fallback.

Assignment of a known function attribute contributes to one typed cell
per lexical function and name. A once-only definition can use static
storage. A repeated function definition places that field and presence
bit alongside its environment, even for a function without captures.
Each evaluation produces a fresh object. The same receiver supplies
its field, closure and defaults. An alias or a bound method reads the
current contents. A missing key raises AttributeError. Deleting
`__doc__` explicitly stores None. The original source string cannot
reappear through deletion.

Unknown intrinsic fields, function dictionary enumeration and
arbitrary attribute hooks still need additional semantics. User
attributes on an instance of a callable class follow ordinary class
lookup. Direct function fields apply only to actual function objects.

## Python syntax

Build the optional parser archive beside the compiler, or point
`IMRE_NATIVE_DIR` at a trusted build of the same revision. The host
compiler only needs the archive for linking a program that parses at
runtime. A cache hit still relinks against the current archive.

```sh
cargo build --locked --profile edit -p imre-syntax
py=python3.14
lib=$("$py" -IB -c 'import sysconfig;print(sysconfig.get_path("stdlib"))')
"$imre" run benchmarks/rewrite/ast_entry.py --stdlib "$lib"
"$py" -IB tests/rewrite/stdlib.py --compiler "$imre" --ubsan
# Optional corpus arguments point at the installed pure Python packages.
args=()
for src in "$black_site"/black/*.py "$pytest_site"/{pytest,_pytest}/*.py "$pytest_site"/_pytest/*/*.py
do
    args+=(--source "$src")
done
"$py" -IB tests/rewrite/stdlib.py --compiler "$imre" --ubsan "${args[@]}"
```

CPython's Python wrapper runs as ordinary compiled code. The native
`compile` boundary currently accepts unoptimized AST requests on text,
with supported flags proven on every reachable path. Child lists share
a managed file token. The Rust owner is released by a finalizer. Each
borrow keeps the token live through its last use. A node or child-list
view occupies 16 bytes on LP64. Metadata alone links no parser code.

Checked modes include exec, eval and single. CPython's `iter_fields` and
`iter_child_nodes` run directly, including from a recursive visitor. Names
from `_fields` and `_attributes` retain a schema proof across iteration and
sorting. Mixing in arbitrary strings discards the proof. Dynamic reads use
the union of the field domains of reachable classes, then one checked
projection into the same layouts as ordinary Python branches. Missing
fields can raise, return a default or make `hasattr` false. Reflected list
items can be nodes, text or None. Escaping text and bytes are copied.
A wide integer exports its low word and count. Only an arbitrary-precision
consumer requests the limbs.

Scalar writes to compatible declared fields share one sparse overlay
allocated on first edit. A deleted optional field reveals its class
default. Another deletion raises. The compiler rejects incompatible
writes, arbitrary extra attributes, location edits and child list edits.
Other limits include dynamic modes without a finite context split,
full syntax-error detail and executable Python code objects.

The corpus driver compares root and statement counts, top-level source
positions, recursive child order, field names, scalar representations and
list lengths and elements. This exercises reflection separately from
Black's normalization and equivalence checks.

A successful instance or exact-type guard narrows an arena row on the
corresponding SSA edge. Re-reading a mutable source cannot reuse that
guard. The physical plan verifies every projected slot against the
receiver schema. A narrowing ABI conversion checks the actual row tag.
The generated `_fields`, `__match_args__` and `_attributes` views point into
static text pools, so a generator returning a tuple of names need not pin
the original parse. Located subclasses share their base's attribute
tuple. Sort, iteration, checked unpacking and materialization consume the
same borrowed sequence. Run the `ast-fields` case for the differential.

## Native numbers

Complex values are a pair of binary64 scalars. Real operands stay real
through mixed arithmetic, including division. Equality against an integer
uses the existing exact integer comparison. Numerical construction,
imaginary literals, components, arithmetic, powers, magnitude, truth and
text output are native. String construction, complex hashing, ordering
errors and compensated complex sums still need work.

The native math table binds positional arity and result domain, while
the target catalog supplies immutable binary64 constants. Huge integer
logarithms round a significand before applying the base formula. Floor
and ceil on integers bypass float conversion. Text and bytes passed to
float use distinct decimal grammars, with Unicode data generated by
`tools/decimal.py` in imre-codegen. Test the constructor, signed zeros,
domain errors, powers, nonfinite values and a retained value on exception
with `complex-private`, `complex-scalar`, `complex-exceptions`,
`math-scalars`, `math-domain`, `math-wide` and `float-literals`.

### Integer lists

Bulk list construction selects signed or unsigned 8, 16 or 32 bit
payloads when every alias and writer fits. Arithmetic and function
parameters keep their logical types. Unknown exposure or an unbounded
write blocks narrowing. Raw copies require identical payloads. Sorting,
temporary buffers, growth and deletion all use the selected stride.
The physical verifier checks element bounds independently of capacity.

A private range cursor feeding one unconditional append through a
side-effect-free body can reserve the complete range up front. Filtering,
early failure and callbacks retain the bounded hint. Later assignments
to the finished list are permitted. See the `compact-*` differential
cases and the [full size measurements](../../benchmarks/rewrite/magnitude/full-dev.json).

### Text, bytes and Black's equivalence visitor

A bound span method stores the same pointer and byte count as its receiver.
The method table specifies argument slots and result shapes. The solver,
verifier and emitter use the same binder. Splitting and trimming return
subspans at code point boundaries for text and byte boundaries for bytes.
Whitespace splitting distinguishes a missing separator from an explicit
one. `splitlines` has its own line break rules, including CRLF. A join
can size a flat homogeneous list once, including fixed-length storage.
The streaming path defers a bad-element error until the input is exhausted
so an exception in the producer still wins. Custom separator protocols,
general buffers and arbitrary `__index__` conversions remain open.

The following command uses the site and corpus arguments above. It reads
five unchanged function definitions from the installed Black package.
The CPython side imports the complete package. The Imre side invokes the
compiled visitor on parsed sources. The harness compares every output
line, including field order, escaping, normalization and the treatment
of nested deletion targets.

```sh
"$py" -IBS tests/rewrite/black_visitor.py --compiler "$imre" --ubsan \
  --black "$black_site" "${args[@]}"
```

This checks the serialization step of `assert_equivalent`. Importing the
application, retrying multiple grammar versions, formatting, comparing
source and destination, and checking idempotence are separate milestones.

## Ordered operator dispatch

For synchronous record slots, unary plus, minus and inversion use the
same implicit lookup as length and truth tests. Arithmetic (including
matrix multiplication), shifts, bitwise operations, augmented operations
and rich comparisons split only the observed record alternatives.
Operands are evaluated once. An in-place hook may decline. A distinct
reflected override on a strict subclass can run before the forward
method. Rich comparisons give the subclass priority even for inherited
slots. Equality defaults to identity after both attempts. The inherited
inequality fallback negates a successful equality result.

Each attempt is an ordinary bound call. Its exception follows the
original unwind edge. Only the NotImplemented singleton continues to
another method. The physical verifier checks method order against the
converged hierarchy, including absent and deleted slots. Native scalar
operations need no dispatch blocks. A pending record operation keeps a
diagnostic and opaque effects but does not feed unknown results back
over a loop before the call expansion runs.

This covers fixed function slots. Dynamic descriptor changes, sequence
fallback through a custom index or iterator, comparison inside containers
and native subclasses need additional support. Operand errors carry the
operator spelling and type names, including sequence-specific messages.

## Percent interpolation

A verified string literal and the operand shape determine the conversions.
Imre parses the template with Ruff at compile time. A tuple supplies
positional values. A dictionary supplies named fields in evaluation order.
Conversion hooks and lookups run on the ordinary exception edges. Layout
rechecks the literal and the shape after those calls have been analyzed.
Only the format fields used by a program select the rendering helpers.
Integer magnitudes use unsigned arithmetic or the full integer layout.
Widths on strings count Unicode code points. Floating fields use a
compiler-generated numeric format and Python's separate nonfinite padding
rules. Widths and precisions supplied by `*`, mixed mapping and positional
state, runtime templates, and user-defined numeric coercion need more work.

A proven failure cuts the continuation only after preceding conversions.
A single reachability pass over that body keeps exception and generator
edges, renumbers surviving calls with their version routes and rechecks
dominance. Regular rewrites retain stable IDs. A focused test redirects
two calls before the cut, then verifies that only the handler call survives.
