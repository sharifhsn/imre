# Decision record for the compiler rewrite

Status **chosen design**. This specifies invariants and acceptance tests.
It does not claim that the implementation already meets them. See the
[reference audit](audit.md), [investigation](research.md) and
[measurements](../../benchmarks/rewrite/README.md).

## One pipeline

1. Index the reachable module graph with the fork's Ruff parser and ty core.
   Build functions lazily from immutable, revision-local arena views. Resolve
   lexical ownership once. Import execution, global values and class body
   effects belong to the program, even if a type checker can ignore them.
2. Construct semantic SSA. Verify it before using any inference result.
   Keep a semantic operation even when its physical implementation is obvious.
3. Solve a linked graph of values, heap locations, effects and capabilities.
   Explore bounded specializations using this same graph. Simplify using
   published facts and register exactly what each rewrite consumes.
4. Freeze a verified semantic revision. Decide storage, ABI, allocation,
   edge conversions, checks and lifetimes together. Lower to typed physical
   instructions and verify those independently.
5. Emit LLVM, link only required native primitives and validate the artifact.
   The backend implements the physical plan. It never tries to rediscover a
   source loop, an ownership proof or the identity of a field.

A single extensible syntax tree through to LLVM was rejected. That tree
neither identifies all control edges nor separates mutable memory from
values. A separate IR per optimization was also rejected. Every transition
would require new rules for exception routing and source identity. A typed
semantic body plus a physical plan preserves one set of def-use and control
edges until explicit expansion. An implementation can share immutable arrays
between levels. Physical edits cannot alter semantic opcodes.

## Representation and construction of semantic SSA

A program owns files, interned names, structural constants and definitions.
A body owns dense block, instruction, edge and value IDs. Use checked u32
indices, typed per domain, and reject exhausted capacity without truncation.
Store positions in side columns as file and half-open UTF-8 byte intervals.
Retain origin chains for desugaring and inlining. A diagnostic translates
to display columns using the original source, preserving both synthetic
and primary sites. Stable cache keys include the owner, revision and
semantic inputs. No arena index alone crosses that boundary.

Use a small fixed instruction header, pooled operand slices and auxiliary
tables for infrequent payloads. Keep operand order. A block has ordered
parameters, a sequence of instructions and exactly one terminator. Each
value has one definition. At a join every predecessor supplies an argument
for each parameter in the same order. Definitions dominate uses. Construct
parameters on demand from lexical definitions. A loop can install a
provisional parameter before resolving the back edge. Seal after all incoming
edges are known, including `continue` and handler edges. An unbound local
has a distinct abstract state and raises on read. It is never silently None.
Preserve the last target of a nonempty `for` after exit, evaluate the
iterable once, and separate exhaustion (which enters `else`) from `break`.

Failure is a control dependency. A fallible operation has an explicit
exception continuation. Its success path can be the immediately following
instruction. This compact form is equivalent to splitting at each invoke.
The result exists only on success. The exceptional edge takes the state at
that operation, including effects before failure, never bindings from
subsequent instructions. The verifier treats each such point as a block
boundary for dominance. Uncaught exceptions propagate through an explicit
exit. A physical lowering can drop an exceptional edge only with a proof
of impossibility. Track active exception, cause and cleanup separately.
Route return, raise, break, close and cancellation through required finalizers
in order, including a replacement exception raised by the finalizer.

Preserve range creation, iterator creation, advance, item, exhaustion,
yield, resume, delegation and close. `StopIteration` is exhaustion only at
the correct protocol boundary. A suspended frame has resume, throw and
close paths and owns everything live across suspension. Lower to a state
machine after consumer specialization. Fuse a producer and consumer only
when repeated iteration, early termination, exceptions, frame escape,
re-entry, `send`, `throw` and `finally` behavior permit it.

## Shared knowledge

The solver owns immutable input bodies and a versioned table of facts.
Monotone transfers connect several domains. Logical IDs never name a payload offset. A fact key identifies
a context and a semantic entity. Keep common facts in dense local columns.
Intern repeated sets. Rare field paths, callbacks and observable capabilities
use sparse entries.

| Key | Information | Some dependents |
| --- | --- | --- |
| Value or edge parameter | Reachable alternatives, constant, numerical bounds, possible sites, callable targets, nullability, origin | Branch feasibility, call edges, operations, layouts |
| Site and logical slot | Possible contents, presence, alias parents and writers, storage demand | Reads, invalidation, tracing, field and element plans |
| Operation and edge | Feasible successors, guards, reads, writes, potential failures, suspension, re-entry | Scheduling, field facts, cleanup, iteration |
| Context and argument | Reachability, actuals, returned roots, transfer to arguments or globals, exceptional escape | Specialization, ABI, caller borrows |
| Scope, module and class | Binding state, initialization order, method resolution, descriptors, global version | Import graph, dispatch, attribute capability |
| Region or site group | Lifetime constraints, observers, identity, finalizers, cycles and outgoing references | Ownership, allocation, scalar replacement |

**Evidence.** Distinguish unreachable (bottom), a proven fact, a fact valid
under a dominating test, a declared policy assumption and unknown (top).
A proof records its dependencies. A guard records the success edge, subject
and memory version. An assumption records the precise policy bit. Combining
evidence requires all its preconditions. A join retains only claims valid
on every incoming path, or a sound union with the path-local constraints
discharged. A failed guard enters another native path with correct semantics.
If there is no implementation for that case, diagnose the reachable
unsupported operation. Never treat a guard as an unconditional assertion.

**Fixed point.** Seed the entry, module execution and declared external
inputs. Evaluating a transfer registers reads and subscribes the consumer
to changes. Joining new information schedules only dependents. Reachable
edges, possible targets, writes, observers and may-effects grow. Must facts
are intersections over feasible incoming states. Read through an unresolved
callee suspends until more input is available. Unknown external operations
conservatively invalidate what they can reach. A cycle cannot justify its
own positive proof. At quiescence audit every reachable obligation for
unresolved bottom. Establish divergence independently or promote unresolved
information to unknown, enqueue dependents and converge again.

Keep short exact unions before widening, separate per-axis limits and
stable deterministic ordering. Widen expanding integer bounds at feedback
edges to an enclosing threshold or infinity. Treat a widened axis as sticky
for that solve. Edge predicates can intersect the widened domain locally.
A hard work limit must conservatively complete or return a diagnostic. No
optimistic result escapes a timeout. Recursion is solved on actual call
edges, including return and exceptionally returned effects. An SCC is a
scheduling unit. Its members need distinct summaries.

**Memory.** Represent abstract locations by allocation site and logical
field or element family. Resolve globals, closure cells and class bindings
as locations too. Possible alias means a weak update. Require a singleton
instance, exact key and exclusive construction or dominance evidence for a
strong update. A single allocation *instruction* in a loop can create many
instances. Preserve initializer facts separately from may-writes. Invalidate
path tests on a potentially overlapping write, deletion, unknown callback,
destructor or resumption. Read effects and write effects are distinct.
Fresh list length, initialized element set and iterator cursor are different
subjects. Version links permit efficient lookup at the current program point.

**Revisions.** Within one revision transfers only accumulate. Deleting a
write, adding a subclass, changing a policy or recompiling a dependency
can also retract facts. Discard the affected dependency closure, including
recursive peers, recompute from bottom, compare public summaries and
backdate equal outputs. Track negative lookups, imported definitions and
specialization keys. Keep file parsing, lexical indexing and independent
body preparation parallel. Publish immutable snapshots, with deterministic
IDs and reduction order irrespective of worker scheduling.

## Specialization and selective dynamism

A specialization key contains the definition, relevant argument shapes,
closed targets, selected constants, module dependencies and policy. Begin
with a context-insensitive summary. Split a context only for a concrete
benefit such as removing a dispatch, boxing boundary or check. Reuse a
matching context. Bound candidate count per definition, total extra body
weight and recursion depth. Generalize the changing axes on overflow and
keep a residual implementation for all reachable alternatives. A call
selects exactly one body at runtime. Record predicted savings, clones and
fallback frequency for later tuning. An annotation can provide evidence of
a convention. `Any` cannot force open storage and an annotation alone
cannot justify ignoring an actual value.

Generate a class schema with inherited symbolic slots, MRO and descriptor
bindings. Traverse uses and reachable aliases to derive capabilities, then
specialize each access. Generate direct operations for a single proven
binding, a small native switch for finite alternatives, and name tables only
where names can vary. Lookup follows data descriptor, instance, non-data
descriptor or class value and missing-name hooks including `AttributeError`
behavior. Overrides and metaclass access need their own rules. Bound methods
capture a receiver and target. Builtin protocol lookup uses the type, even
if an instance contains a same-named field. Ordering, reflected precedence,
subclass priority, `NotImplemented` and exception propagation are explicit
branches. Callable selection preserves argument evaluation order, default
object identity, keyword errors and decorator application order.

| Observation | Minimal additional machinery |
| --- | --- |
| Initialized, fixed, never-deleted field | None beyond payload |
| May be missing, assigned None, or deleted | Presence independent of payload, optional default lookup |
| Known alternatives of attribute or receiver | Typed projection or switch |
| Unknown name over closed schema | Per-class names and accessors for demanded operations |
| Extra names or aliasable `__dict__` | Side storage with stable identity, order and write-through behavior for affected objects |
| Namespace inspection | Reachable module binding table, ordered execution, deleted states and re-export dependencies |
| Dynamic class writes | Invalidate dependent lookups or guard a version and perform bounded native lookup |
| Unbounded new code, missing native cases or unknown descriptors | Precise unsupported-use diagnostic |

Propagate capability demand back to every possible allocation. A use behind
a live callback counts. Losing precision might add an observer and therefore
invalidate earlier layout decisions. Keep compile-time metadata out of the
executable unless an operation observes it. See also the [capability
catalogue](../native_capabilities.md).

## Physical decisions and ownership

Solve placement over communicating slots, including block parameters,
formal and result slots, fields, container payloads and closure environments.
Record equality constraints for shared storage. Permit explicit conversions
at boundaries where alternatives differ. A call's ABI is chosen jointly with
all callers in its context. A recursive group reaches agreement before any
member is emitted. Prefer constants, exact scalars, checked operations with a
complete wide path, finite tags and fixed layouts. Unknown contents require
a complete residual native case or a diagnostic. An uncertain bound alone
never entitles a backend to truncate a Python integer.

Compute borrowable roots and possible clobbering events from the same facts.
Annotate physical values with trivial, owned or borrowed disposition. A
borrow carries its root through forwarding, projections, argument passing,
returns and joins. Prove lifetime through last use on every path, including
failure. Mutation of an unrelated field need not hurt. Mutation of a list
slot can end a borrow of its element even when the list stays live. A
reallocation can end a borrow of its backing buffer even when the element
remains. Keep an owner when any relevant proof fails. Insert transfers,
copies and destruction on edges after liveness. Verify one consumption per
owned value per path. Check replacement retains before releasing an alias,
and protect arguments during re-entrant destruction. Suppress cycle handling
only when acyclicity or a group lifetime has been proved.

Select eliminated, scalar-replaced, stack, region, or individually managed
allocation according to escape and observation. A mutable connected graph
whose external lifetime is bounded can use compact IDs in a stable region.
Keep logical handle identity separate from relocatable payload. Validate
region ownership at cross-region edges. Promote the required group or use
independent storage when a child escapes. Escaping weak references, observable
destructor timing, finalizers and callbacks constrain bulk destruction.
For unbounded recursive graphs require explicit ownership and cycle handling.
Preserve shared subtrees and mutable child lists in either representation.

Verify physical operand types, ownership, error paths, offsets, alignment,
layout sizes, result conventions, guard coverage and policy consistency
before emission. LLVM may optimize legal instructions further. It cannot
justify a missing check after the fact. Link optional native primitives in
separate members and let the linker discard dead sections. Measure both
the main image and the deduplicated required libraries.

## Policy contract

Default integers have Python value semantics. Keep small values immediate
when possible. Use operation-specific range proofs or a checked result with
a complete wide path. Policy `-C int-overflow=wrap64` maps each integer
source and result to its signed two's-complement residue modulo 2⁶⁴. This
changes observable values and subsequent control flow. It is independent
of optimization level. Its benchmark results have their own column.

* Reduce literals, parsing, conversion results, arguments, fields, element
  values and return values consistently. Keep booleans distinct as Python
  requires. Integer addition, subtraction, multiplication, unary minus,
  absolute value and nonnegative integer exponentiation reduce modulo 2⁶⁴.
  Three-argument modular exponentiation retains its own Python contract on
  normalized inputs, including negative exponents and modulus checks.
* Signed comparisons and hashing operate on the normalized value, including
  Python's special hash of −1 and equality with equal floats and booleans.
  Bitwise operations use the low 64 bits. Negative shift counts raise.
  Counts ≥64 yield zero for left shifts and the sign fill for right shifts.
  Branch before shifting. Never mask the count to six bits.
* Floor quotient and remainder follow Python signs. Zero raises. For
  `MIN // -1` return MIN, with remainder zero. Check **before** machine
  division or remainder. Mixed float operations, true division and negative
  powers use Python semantics on normalized operands. Float-to-int truncates
  a finite value exactly before reduction. Infinity and NaN still raise.
  No unchecked out-of-domain LLVM conversion, poison flags or overshifts.
* Range endpoints and step are normalized at construction. Preserve Python
  stop behavior, zero-step errors and termination with a widened internal
  distance or remaining count. Never allow a wrapping induction step to
  turn a finite range infinite. Sizes, bounds, indexing normalization,
  address calculations and allocator metadata remain checked. Wrapping
  a language integer cannot authorize a memory error.

Use a stable policy encoding in contexts, summaries, generated code,
manifests and cache keys. Keep floating-point contraction, relaxed NaN
rules, assumed bounds, external closed-world guarantees and ownership
contracts disabled unless each gets its own precise semantics, legality
checks, safety tests, evidence and cache dimension. A narrower proven fact
is always preferable to another exposed knob.

## Adversarial review and decision

| Workload | How this design could fail | Required evidence or corrective action |
| --- | --- | --- |
| Go | Conflating every square with one singleton, assuming a late field is initialized, invalidating a neighbor iterator on an unrelated update, or making a child dangle after board reset | Run full seeded checksum and vary seed and size. Compare recursive reads across both layouts. Replace a list from an alias in a negative control. Check presence, allocations, RC, peak RSS and instruction attribution. Distinguish tree from board lifetime. |
| Numerical loops | Widening too early, wrapping a range endpoint, taking an invalid division or hiding a slow ownership path across a call | Test nested loops, alternate signs, overflow boundaries and function and container round trips. Verify optimized and unoptimized output and inspect generated IR for tag operations. Measure both policies separately. |
| Black and dependencies | Treating decorator union as a failure before actual call resolution, losing descriptor binding, observing a mutated child list through an alias, or missing generator cleanup | Report first reachable blockers. Compile upstream sources, compare CPython errors, equivalence checks and repeated formatting with safety on. Check generator close during exceptions. Time only after correctness. |
| Python AST | Mistaking a compiler ID for Python identity, keeping two parser trees, or losing an end offset | Compare all fields, order, spans, type comments and syntax rejection on the preserved corpus. Check repeated handles, replacement, deletion and aliasing separately. Measure parser and exposed tree memory. |
| pytest | Assuming an import is immutable or a callback cannot register another hook | Exercise assertion rewriting, hook registration, introspection and exceptional fixture teardown. Compare collection, output and failures before performance. |

Choose semantic SSA with sparse interprocedural dependencies and late
layout. Compared with an interpreter plus speculative tracing this places
more pressure on the static model and requires explicit diagnostics. Compared
with early monomorphization it requires a richer solver but can use actual
callers and heap writes. The largest risks are conservative heap merging,
solver memory, over-specialization and hidden exceptional paths. Revisit
partitioning, storage and budgets with counterexamples and profiles. Retire
a design that requires repeated shape recognizers to pass the table.

## Engineering gates

Keep independent crates for IR, analysis, physical decisions, source
translation, emission and the driver. The kernel must test without Ruff,
ty or a linker toolchain for compiled Python. Measure scoped Rust check,
build and tests after leaf, shared-schema and frontend edits. Verify
convergence, invalidation, malformed inputs and policy isolation first.
At integration checkpoints run CPython differential and ownership checks,
the reference workloads and broad compatibility suites, recording rejections
as well as successes. An unsupported case remains visible.

Fingerprint sources, import resolution including negative searches, options,
compiler, runtime, target, linker and toolchain inputs. Reuse unchanged
units and validate stored outputs. Avoid caching an untracked linker
environment. Measure fresh, repeat and changed inputs separately. Keep
failure status next to timings. Preserve historical measurements and
release comparisons with their revisions. Keep a storage budget for
rebuildable artifacts. Never evict the only copy of a source or result.

### Lexical storage and environments

ty provides a direct use-to-owner relation for ordinary lexical bindings.
A closure receives cell references for its own uses and for enclosed
functions it constructs. An inlined eager comprehension can read enclosing
SSA values directly. Its own captured loop bindings live for one evaluation
of that comprehension. A new evaluation allocates fresh bindings.

`Cell` creates an empty binding. `Capture` projects a hidden environment
field. Neither operation reads the binding. `ReadCell`, `StoreCell` and
`DeleteCell` carry the specific reference as an operand. The verifier
checks reference use, dominance, lexical interface and capture order. A
definition consumes evaluated defaults followed by cell handles. Analysis
tracks content by allocation site and environment fields by declaration.
A sibling function can write through a cell shared by both environments.
A closure can recursively reference itself through its own cell.

Native environments and cell contents have statically selected layouts.
The declaration determines the environment interface of every version.
A repeated definition with defaults has fresh default storage. A normal
top-level function usually has no environment. An implicit call selects
the environment of its verified class slot. A bound method preserves the
environment it obtained at attribute lookup, even if a later statement
replaces the method. An attempted read or deletion of an empty cell raises
`UnboundLocalError` in its owner and `NameError` in the nested scope.

### Passing lexical bindings by value

A shared cell is necessary if separate users may observe different
bindings. Mutation of the object in a binding is a distinct question.
For each reachable store the analysis records every possible target.
A single owner store in an entry with no incoming edge must precede all
uses of that cell, including capturing its handle. A later store,
deletion, store from a sibling or unknown store target invalidates
the proof. The physical plan copies the payload only if the proof holds
for every member of the storage group. Records keep their identity
through a copied reference.

When a function carries one simple capture, has no defaults and has no
observed function identity, that value or cell pointer can itself serve
as the hidden argument. Otherwise the named environment breaks recursive
layout dependencies and preserves identity. Both choices use the same
declaration and slot facts across every specialized body. The verifier
checks the storage group and proof before emission.

### Lending storage to a fresh result

Lifetime facts distinguish replacing an element from changing length.
A single, nonrecursive callee returning one fresh allocation in its
entry may use its direct caller's storage. There must be exactly one
incoming call with that precise result. No other return, external store,
identity observation, unknown retention or suspending operation may
expose the address. Every alias in the caller must be dominated by the
call, including block parameters. A previous iteration's live reference
would have to cross a parameter outside the dominance region or survive
in abstract memory. A parameter is defined at its own block entry.
Its peers are simultaneous and unavailable before that point.

Layout separately decides whether the element ABI and stack budget
justify a list buffer. Known fixed literals and fresh concatenation and
repetition results may use one. A possible resize disqualifies it. A
borrower receives a typed slot separate from its source-level arguments.
It returns managed storage when the runtime length exceeds capacity.
Each buffer charges the owning frame up to 512 payload bytes plus
header and alignment against the 4 KiB budget. The verifier checks
both ends of the plan before emission. `plan --dump` shows reasons for
retention, the owning call and the selected capacity.

### Guarded continuation specialization

A range whose bound grows as a power, shift or factorial may justify
splitting its continuation. A monotone transfer supplies the largest
nonnegative input whose result fits a signed word. The optimizer may
insert an inclusive predicate on an already evaluated integer. A block
argument on its true edge obtains a proven interval. The residual
region keeps all original instruction IDs and the full numeric domain.
No source call, effect or exception is replayed. Normal shape selection
can separate callers with distinct intervals. Both continuations keep
the same semantics. Only the explicit wrap64 policy changes results,
and that policy skips this guard.

Growth is charged against the call specialization budget. The pass
currently excludes recursive groups, large bodies, a second guard,
exceptional resumptions and tails with new definitions or cells. It
re-verifies and re-solves a candidate revision before accepting it.

### Bounds on mutation

The shared store operation records instructions that write through an
alias. For fresh integer lists with complete writer sets, the solver
can bound the contents after convergence. Independent assignments and
construction determine the seed interval. A copy from the same root,
including a tuple permutation, contributes zero growth. A translated
read contributes its displacement times an upper bound on dynamic writes
in this activation. Every index may alias every other index. A single
unclassified writer, an escape or an unrepresentable endpoint vetoes
the proof.

The visit analysis peels strongly connected regions with a unique entry,
an exclusive finite cursor and a mandatory successful step on every path
back to the header. It keeps original incoming edges when checking nested
entries. Checked multiplication accounts for nesting. Header work can
run once more on exhaustion. A fixed depth budget returns unknown for
deeper cycles. Both scalar and memory limits feed the same fresh solve
before layout, so they reach loads, stores, calls and result types.

### Typed iterator products

Iteration has a cursor identity and a separate logical result site for
products such as tuples from zip and enumerate. Component slots, aggregate
element facts, writes and projections refer to the product. Constructor
effects and cursor consumption refer to the producer. A cursor input to
iter is returned by identity. The allocation plan gives a cursor a local
slot only under the ordinary exposure proof and frame budget.

Traversal selects a concrete source layout for every input. An existing
iterator is a pointer to its current state. An independent traversal of
a sequence has a private position. Each distinct layout gets a native step
routine returning a readiness flag and a typed value. Zip requests inputs
in order, including when the same iterator occupies several positions.
Exhaustion can consume an earlier lane without delivering a tuple.
Enumerate advances its counter after the source succeeds. Wide starts and
unbounded counters use Python integers under the default policy. A final
word increment uses defined modular arithmetic even when no further item
can observe it. Cursor consumers share the routines, including next with
or without a default and list materialization.

The first adapters cover positional zip and positional enumerate with an
optional start keyword. Strict zip, custom iterator methods, generator
resumption and observable tuple identity require further work.

### Sequence length in abstract memory

A site has separate cells for elements and length. The constructor
publishes a length without marking the object resized. Resizing via any
alias invalidates the tight bound for every subscriber. Successful length
queries and list materializations fit the machine index domain. A range
may still iterate more times than that domain allows. Iteration derives
bounds from its items independently.

A builder and its private cursor in the same preheader have matching
lifetimes. When one direct append is the only element writer and sits in
an acyclic successful turn, the input cardinality bounds the number of
emissions. Filtering permits zero. A second resize or mutable source
widens the result. This evidence is separate from the capacity hint.
It informs range endpoints, enumeration indices and arithmetic through
calls. It does not authorize unchecked stores.

## Interleaving private production and consumption

`Analysis::local_fields` answers a conditional question. Given concrete,
private, distinct record arguments and scalar parameters, which writes
can escape the call, can it fail and does every successful return forward
the first receiver? It reuses the receiver provenance graph of the
initialization analysis. Every access must name a definitely initialized
numeric field through a proven receiver copy, with ordinary attribute
semantics. Readiness, type lookup, numeric totality, explicit exceptional
edges and a finite control-flow proof all matter. An unknown call,
recursive body, descriptor, observable identity, finalizer or publication
blocks the proof. A rejected query gives no permission to reorder work.

The first consumer scans the whole SSA region with roles for a count,
the collection, the current element, the first element and the updated
accumulator. Use the verified cursor, single entry and single back
edge. Interpret all block arguments and account for each operation.
The producer must allocate a fresh record per distinct position and
write each position once. A repeated one-slot list filled by index
requires the exact same count as its range. Empty lists and comprehension
builders admit one ordered append per position. Intermediate traversals
may update the current row. The final state must start at the first
element, fold the suffix in order and keep the first object's identity.
A helper can supply that reduction. Method names, field counts, numeric
representations and the arithmetic inside each admitted stage are
independent of the schedule.

The number of row visits and calls per stage stays fixed. At most one
stage may fail. This preserves its first failing index. As elsewhere,
failure to allocate an eliminated temporary under memory pressure is
outside the optimization contract. Preserve the original program behind
a count guard for nonpositive and oversized inputs. Retain the seed
allocation separately, use the normal calls in the fused loop, solve
again and let the ordinary lifetime analysis choose scratch storage.
No backend directive grants a record stack lifetime. The physical graph
still verifies every choice. Additional forms such as a reducer that
changes the identity of its accumulator, nested iteration, nonnumeric
fields and captured kernels currently take the original path.
