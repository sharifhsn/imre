# Rewrite status

The [goals](../compiler_goals.md), [recovery instructions](audit.md),
[design](architecture.md) and [reference measurements](../../benchmarks/rewrite/README.md)
are independent of the current build state. The reference implementation
is available only from the tagged history.

## Reading this log

These checkpoints are chronological. [The wildcard import
results](#typed-wildcard-imports) include
native execution and outstanding failures. Earlier sections describe
intermediate states of the rewrite.

## Semantic IR

The old compiler and embedded LLVM templates have been removed. This
checkpoint intentionally has no working compiler executable. Application
and historical integration tests remain outstanding. The AST and native
libraries are separate validation and primitive sources.

Run `cargo test --locked --profile edit -p imre-ir` and
`cargo clippy --locked --profile edit -p imre-ir --all-targets -- -D warnings`.
The first isolated test run passed ten tests in 2.48 s including building,
with 149,524 KiB peak RSS. It covered a 20,000-edge graph, exceptional
dominance, malformed edges and uses, late loop arguments, iterator success,
generator continuations, compact rows and policy separation. These tests
cover representation and verification. They do not execute Python.

Run `python3 -IB tests/rewrite/reference_units.py` with the reference
commit present. It verifies all 913 original Rust test markers in 165
files by source digest and location. Add `--export PATH` for an exact
copy with the old helpers in a new directory. This is a recovery check.
The tests still need to be satisfied independently by the new compiler.
All standalone test programs and external expectation files remain in
the source tree.

## First source checkpoint

Build with `cargo build --locked --profile edit -p imre-compiler`.
Run `target/edit/imre inspect path/to/file.py --dump` to view semantic
operations, arguments, spans and edges. Set `IMRE_TIMINGS=1` to split
frontend and verifier time. Omit `--dump` for the inventory alone.
Inspection covers one source file and includes dead definitions. A pending
count measures unsupported syntax encountered during translation. Zero
pending does not imply a working native implementation or resolved imports.

The driver consumes the same indexed Ruff tree as ty core. It uses place
tables for lexical ownership, global cells and comprehension scope.
The full annotation checker has left the driver dependency graph. Flow
and layout need linked runtime facts. The reference type diagnostics are
still restoration work. New SSA construction preserves short circuits,
joins, nested loops, comprehension targets and distinct exhaustion edges.
Function defaults and keyword names are explicit in the IR.

| File | Functions including module | Blocks | Values | Pending |
| --- | ---: | ---: | ---: | ---: |
| primes | 2 | 14 | 105 | 0 |
| Go | 39 | 290 | 2,257 | 3 |
| Black 26.12.0 package initializer | 39 | 681 | 8,762 | 89 |

Go still has two assertions and a slice. Black's small entry module alone
says little about Black. The initializer inspection above also omits imports.
Use the [measurement inputs](../../benchmarks/rewrite/README.md).
Eight frontend and ten IR tests passed with
`cargo test --profile edit --locked -p imre-frontend -p imre-ir`.
Moving a test dependency out of the driver aligned two Cargo feature sets.
Two configurations of bitflags had forced a duplicate rebuild of the
parser dependency chain. A subsequent warm IR, frontend and driver build
took 6.38 s. A frontend edit including concurrent lock wait took 20.20 s.
The driver at this stage is 17,224,144 bytes and has no native backend.
These are development samples, not equivalent full compiler comparisons.

## First fixed point

`imre analyze FILE --dump -C int-overflow=python` reports reachable blocks,
value alternatives, integer ranges, allocation roots, effects, storage
contents and unresolved sites. The wrap64 mode uses the same commands.
These are candidate facts for lowering. The physical verifier must still
check that each operation has a safe implementation.

The queue subscribes blocks to semantic values, slots, callee returns and
effects. Changes to any of these can activate new paths. Calls bind
positional and keyword arguments, definition-time defaults and receivers.
Recursion propagates on actual call edges. Expanding bounds widen per
endpoint, separately from other alternatives. A failed solve cannot supply
a layout. This version uses one context per function, conservative class-wide
field joins, allocation-site elements and fresh solving after edits. More
precise memory versions, context splitting and incremental solver reuse
remain work.

| Program | Mode | Live functions | Blocks | Call sites to source functions | Slots | Block evaluations | Unresolved sites |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| primes | Python | 2/2 | 14 | 1 | 4 | 94 | 0 |
| primes | wrap64 | 2/2 | 14 | 1 | 4 | 110 | 0 |
| Go | Python | 35/39 | 236 | 53 | 123 | 1,352 | 0 |
| Go | wrap64 | 35/39 | 236 | 53 | 123 | 1,452 | 0 |

Both Go solves took about 65 ms using the edit profile on this worker.
The pending syntax in the previous table was unreachable for this entry.
Run `cargo test --profile edit --locked -p imre-ir -p imre-frontend -p imre-analysis`.
The first run passed 27 tests in 5.77 seconds including compilation.
A recursive graph test checks equal effects across policies, a mutable
integer field and stable children. It does not yet prove an emitted borrow
or a performance win.

## First physical plan

Use `imre plan FILE --dump -C int-overflow=python` or
`-C int-overflow=wrap64`. The plan selects actions, concrete slot and ABI
layouts, integer evidence, nullable pointers, finite variants and container
storage. It unifies the storage of arrays visible through the same aliases.
The physical verifier checks conversions, branch conditions, reachable
edges, call bindings and arithmetic preconditions. Additional work is needed
for full lifetime verification and broader protocol dispatch.

| Source | Mode | Word values | Wide-capable values | Word binary operations | Checked binary operations |
| --- | --- | ---: | ---: | ---: | ---: |
| primes | Python | 9 | 33 | 0 | 3 |
| primes | wrap64 | 42 | 0 | 3 | 0 |
| Go | Python | 383 | 236 | 14 | 30 |
| Go | wrap64 | 619 | 0 | 44 | 0 |

These counts describe scalar SSA values including block arguments. They
exclude integer components of unions, container layouts and dead bodies.
They do not measure executed instructions. The 29 tests for IR, analysis,
layout and frontend include linked call, field, element, alias and policy
tests. See [native expansion decisions](research.md#native-expansion-decision).

## Module storage and ty

The first compiler query on the [ty fork](https://github.com/sharifhsn/ruff/commit/e793e7ab155be35c8f5d569eaf187df9fd4ea1fe)
replaces the frontend's independent scan for cross-scope references.
The [design note](research.md#which-module-bindings-need-shared-storage)
explains class lookup and overloads. Use `cargo test -p ty_python_core --lib`
in the fork. All 111 tests passed. With debug assertions off for that
crate and `TY_PREINDEX_VERIFY=1`, the index_bench example reproduced the
1,161,283-byte vendored stub index and round-tripped all 13 entries.
The scoped Clippy check retained pre-existing warnings in other files.
The dependency-wide deny-warnings run failed on four existing bare URLs
in ruff_python_ast/src/nodes.rs using Rust 1.101.

The edit build of imre-compiler after changing the dependency revision
took 147.11 s (766,080 KiB peak RSS). The next targeted test build took
2.68 s. All 30 tests passed, including an edit sequence that changes
the module storage required for a name without exposing a shadowed local.
The four plans above retain the same counts. Go's sorted symbol ordinals
change. Its function actions match after eliding those ordinals. Black's
entry file still has 89 pending sites. Reading a captured cell still
needs closure lowering. This query identifies which module bindings are
observable from nested code, independently of closure representation.

## First end-to-end native checkpoint

Use the [native build and test commands](native.md). Native code now
executes both Go and primes from the staged Codon suite, including Go's
mutable graph, recursive traversal, range and list iterators, integer sets
and deterministic random draws. The default and wrapping programs matched
the independent CPython checksums. Neither Go mode won the paired median
at this checkpoint. Track timings and raw evidence in
[the measurement log](../../benchmarks/rewrite/README.md).

The primitive differential suite passed 5,646 pairs with 33 checks per
pair at O0, O3 and trap-based UBSan. Sixteen end-to-end programs passed
under both policies at O0 and O3 with UBSan, including negative steps at
the signed boundaries, mixed numeric comparisons, aliased graphs, default
arguments, tuple projection, mutations, random sequences and unhandled
errors. Test failures led to fixes for widening a nullable pointer into a
larger union and for indexing a tuple returned by divmod.

Application compatibility remains incomplete. Class-body annotations and
try statements still block the historical integers, tagged_arithmetic
and masked_arithmetic fixtures. The first native checkpoint performs
a fresh solve and Clang invocation on every build. It has no artifact
reuse yet. The old AST and Black results belong only to the recovery
checkpoint.

## Lifetime and placement

The converged alias sets now feed a shared exposure summary for allocation
sites. Return, storage, identity, loop-carried aliases, suspension and
uncertainty can prevent frame placement. A helper can still borrow and
mutate a record. The iterator's retained input is a separate abstract
memory cell from the elements it produces. This adds source cells to the
earlier slot counts. Layout uses a conservative 4 KiB per-function budget
for fixed-size frame allocations and verifies the lifetime proof.
Records with large inline aggregates and dynamically sized buffers keep
managed storage. The conservative analysis still treats every store as
a possible escape. The fast targeted Rust test set now includes 33 tests.
All 16 end-to-end cases also passed again at both optimization levels
with UBSan traps in both modes. See [paired measurements](../../benchmarks/rewrite/README.md#frame-placement).

## Semantic loop optimization

At O1 and higher, `imre-opt` consumes a converged analysis. It identifies
natural loops with a finite private range, checks each possible path
through one iteration and derives the interval of the accumulator's
change relative to its header value. A zero-initialized integer with
one direction of change and only a zero test on return permits an early
return when all remaining operations are proven discardable. A signed
range has at most 2^64 − 1 terms. In wrapping mode the proof is restricted
to unit steps or zero to exclude a full turn. Nested cycles, shared
cursors, possible effects and possible failures reject the transform.
See the [research notes](research.md#loop-demand-and-observable-work).

Edits use edge splitting with typed handles. Every edited body must
verify, and analysis starts over before representation selection. O0
remains an independent reference for semantic transforms. Four Rust
optimization tests and all 19 end-to-end cases passed, including a later
division by zero and a count returning to zero through wrapping. The
[paired results](../../benchmarks/rewrite/README.md#zero-test-on-a-count)
cover both policies.

## Definite presence and deletion

The same logical places used for mutable state and lifetime now drive
field, default and global readiness. The analysis follows paths on which
a slot might still be absent. At an exceptional edge the write has not
yet succeeded. A read or publication on such a path disqualifies the
slot. A two-bit SSA alias analysis separates possible from certain
receiver aliases. A setter on a possible alias cannot establish a write.
The proof requires all constructors and tracks a single unpublished
argument through known helper calls. Recursive re-entry, unknown exposure
or a reachable deletion keep checks. Deferred fields populated by another
phase of the application usually retain checks as well.

The physical plan chooses flag storage once for all loads and stores.
Deleting a tracked field or global checks presence, clears its retained
payload and resets the flag. Deleting a local uses the existing unbound
state. Collection deletions have semantic IR but still lack native
lowering. A missing read followed by an independent later write can now
converge to a type while still raising at the original read site.

41 Rust tests and 25 end-to-end cases passed, the latter at O0 and O3
with both policies and UBSan traps. The CPython checks caught an incorrect
exception category for a deleted top-level SSA name. See the
[paired Go results](../../benchmarks/rewrite/README.md#definite-presence).

## Source modules

The [ty fork](https://github.com/sharifhsn/ruff/commit/3efc803316d80dace37d3d7ecb75dd1a90f52114)
supplies `source_imports`, a Salsa query over statements in the shared flat
AST. Its 113 core tests and 13 byte-for-byte pre-index load checks passed.
The CLI searches the entry directory followed by each explicit `-I DIR`.
Runtime resolution excludes typing stubs. The compiler can also accept
updated in-memory files without replacing the database. File IDs own
global slots. Initializers participate in the ordinary call graph and use
single-threaded native guards. Recursive imports see a partially initialized
namespace. A child is published on its parent upon first successful import.
See the [upstream discussions](research.md#source-imports).

The Rust tests include live source edits and adding a missing implementation
beside a stub. The native package harness checks eleven cases against
CPython, including re-exports, side effects, repeated imports, order,
cycles, identity, module attributes, deletion and namespace packages.
All cases passed at O0 and O3 in Python mode and O3 in wrap64 with sanitizer
traps. The 25 single-source cases also passed. An old fixture was named
`random.py`, which would now shadow the library module. The harness prefixes
all generated filenames and separately checks intentional shadowing.

```sh
python3.14 tests/rewrite/modules.py --compiler target/edit/imre --clang clang --ubsan
imre inspect benchmarks/rewrite/black_entry.py -I "$SITE"
IMRE_TIMINGS=1 imre analyze benchmarks/rewrite/black_entry.py -I "$SITE"
```

The Black 26.12.0 source probe calls the full safety entry with `fast=False`.
On CPython 3.14.5 it formats the assignment as `x = 1`. With only the
application site directory on the search path, the compiler discovered 99
units including the driver. 122 of 2,086 functions were marked reachable,
4,333 abstract slots were populated and analysis reported 1,723 unresolved
sites. This is a failing application probe. Many failures are consequences
of missing imports. The standard-library Python source directory was
not supplied in this measurement.

Known gaps include eager parsing of syntactically referenced files, a
single entry script, wildcard and dynamic imports, modules implemented in
extensions, explicit shadowing of a child module by a re-export of the same
name, caught initialization failures, concurrent initialization and mixed
module or callable values requiring dispatch. The frontend still resolves
some library names to a narrow set of built-in primitives in the absence
of a source implementation.

### Standard library and registry

```sh
STDLIB=$(python3.14 -c 'import sysconfig; print(sysconfig.get_path("stdlib"))')
imre analyze benchmarks/rewrite/black_entry.py -I "$SITE" --stdlib "$STDLIB"
```

With the CPython 3.14.5 sources and Black 26.12.0 this discovers 9,396
functions and 1,167 classes. The dedicated root removes 23 unresolved
imports of `types` and changes the reachable graph. Adding support for
constant keys in `sys.modules` removes the 44 unresolved imports of
`collections.abc`. Across the latter change the analysis count went from
2,816 to 2,765 unresolved sites, with 287 live functions. Of the remaining
sites, 1,191 involve class body statements and 206 involve base classes.
Both commands still fail to compile Black. Counts are diagnostics across
the graph and include downstream failures.

The registry supports named module aliases, reads, deletion and repeated
registration of one concrete module. The generated code checks initialization
when observing a source module through the registry. The frontend tracks
whether a program may access the entry namespace through a re-export of
`sys` as well as direct imports. Unsupported cases include replacement of
a real source or native module, unbounded keys, arbitrary objects and
unknown native startup state. The compiler does not import any Python
implementation at compile time. See the [tradeoffs](research.md#source-roots-and-the-import-registry).

All 47 scoped Rust tests and Clippy passed. The 17 package and 25
single-source cases passed differential checks with UBSan traps. Those
checks found a disagreement between analysis and lowering about singleton
identity. Both now use the same proof.

## Class execution and inherited lookup

The semantic class instruction takes evaluated bases and an ordered
namespace. Assignments, imports, function defaults and decorators execute
in order. A repeated binding retains its position. Class-local bindings
are visible to the outermost iterable in a comprehension. The inner
scope skips the class, and its loop target stays local. Verification
found this issue while compiling CPython's `calendar`.

The [fork's C3 implementation](research.md#runtime-classes-and-ancestor-order)
orders the actual bases in the linked graph. Both ty and Imre use the
same small library. Its reference test enumerates 64,000 merges. The
two MRO tests and 65 class-filtered tests in ty passed, as did the kernel
tests and Clippy. The local Rust build of the ty test driver took about
nine minutes. A new Imre dependency pin took 124 seconds. An isolated
frontend edit took five seconds. These were individual development builds.

The solver subscribes to missing slots as well as populated ones.
A class map lookup can see an earlier member again after deletion of
an override. Ordinary instance attributes take priority over non-data
descriptors. Bound methods retain the concrete receiver shape. The
physical plan emits ordered tests only for candidates that can exist,
and stops at a definite binding. A single-visit proof across guarded
module entry, the call graph and control-flow cycles protects static
class storage. A constructor checks non-None results after the call.

At this checkpoint 51 Rust tests and Clippy passed. The native checks
cover 31 scripts and 18 package cases, including a three-file diamond,
a saved bound method, changing class and instance attributes, an
aliased base, defaults, decorators and deletion. Unsupported cases include
repeated class construction, control flow within the namespace, metaclasses,
custom hooks, mutable initializer selection, and some dispatch involving
multiple concrete receiver types. The compiler diagnoses several custom
descriptor and attribute hooks that would invalidate direct access.
Python's complete object protocol remains unfinished.

On the same Black and CPython source graph the unresolved count became
1,115. Class statement rejections fell from 1,191 to 20. There are
73 unresolved or non-unique bases. Only 252 of 9,401 functions were
marked live. Some unresolved class inputs now block entire definitions,
so the count is not an estimate of remaining implementation work.

## Context-sensitive calls

Function definitions own defaults and Python callable identity. An
implementation shares the immutable body with the original until a
rewrite changes it. A route is keyed by caller, instruction and source
declaration. The residual definition handles every unselected input.
A copy includes its whole recursive component and redirects internal
calls together. The verifier checks signatures, identities and route sites.

The selection key includes concrete receiver and callback kinds, boolean
constants, word eligibility, and known item kinds. Both optimization
levels can split conflicting calls, including calls that produced a
spurious error in the broad solve. Recompute all flow facts after every
round. Once the graph stops changing, unresolved uses still fail. A
maximum of eight implementations per declaration, six rounds and an
additional live program's worth of rows (clamped to 1,024–65,536)
bound growth. The [research notes](research.md#choosing-and-verifying-call-contexts)
explain the invariants and limitations.

All 59 scoped Rust tests passed, including a one-row-short budget for
mutual recursion and two wrappers that reuse existing versions. Native
differential checks passed on 39 scripts and 18 package cases with UBSan
traps. They cover shared mutable defaults and UTF-8 indexing, including
out-of-bounds negatives. A forward string cursor advances by one code
point without rescanning its prefix.

With the Black and standard library inputs, two rounds added 52 function
versions and 1,500 rows. The final solve has 304 live implementations out
of 9,453, 1,264 unresolved sites and 1,142 distinct diagnostic lines.
The earlier 1,115 sites corresponded to 1,111 distinct diagnostic lines.
Some newly separated calls expose additional unsupported operations.
This graph still fails analysis. Rechecking all unchanged bodies per
round also makes the rejection slower.

## Verification lifetime and sparse reachability

`VerifiedProgram` takes ownership of a fully checked program. The public
interface allows read-only access, versioning a checked function, checking
a single dispatch change and replacing a body after local verification.
An unsuccessful edit preserves the old body. Each replacement checks
source spans, operands, signature consistency, routes and dominance,
including exceptional paths. Nothing holds on to the dominator tables
of all functions. Rewriting still invalidates the old semantic solve.

The solver gives every function a header and allocates the dense fact,
block and edge tables before publishing its first arguments. An inactive
function allocates no such rows. [Identical Black diagnostics and facts](../../benchmarks/rewrite/README.md#reusing-verification-across-context-changes)
accompany a 32% drop in median analysis time. 61 scoped Rust tests,
Clippy, 39 scripts and 18 packages passed. A deliberately invalid body
replacement tests that verification remains mandatory after specialization.

## Bounded iteration after widening

The analysis library now owns [cursor-loop discovery and relative transfers](research.md#iterator-limits-and-affine-updates).
Both range refinement and the zero-test optimizer consume them. A completed
coarse solve establishes the bounds on input values. Relative updates
must cover every feedback path including unchanged values. For up to N
steps, the header can observe N updates. The body can see only N−1
prior updates, plus its current partial update. Project in i128 and keep
only representable intervals. In particular, `x += 2` before `x -= 1`
can still require arbitrary precision even when the net increment fits.

For a program with new bounds, replay the fixed point from bottom under
the same policy and routes. This charges another solve and benefits
callees, aliases, storage and return values. Statistics expose both
transfer counts. No refinement runs on failed solves or in wrapping
mode. Only single-entry cursor loops with acyclic iteration bodies are
accepted. Breaks, nested cycles and handler edges restrict coverage.

Go's final solve proves bounds on 101 SSA values. Its layout goes from
390 to 530 word values, from 239 to 99 arbitrary-precision values and
from 30 to 21 checked binary operations. The coarse pass transferred
958 blocks. The refined pass transferred 678. There were 66 passing
scoped Rust tests, 42 passing scripts and 18 passing packages including
UBSan and differential checks for growing a list during traversal,
descending ranges and transient overflow.

## Dependency and effect storage

One ordered observation dictionary per revision enables word-at-a-time
unions on the condensation graph. Each component keeps only its nonempty
words. Cross-revision equality compares observations. A stress test
checks overlaps, duplicate unions and clearing the accumulator against
a tree-based reference. Subscriber lists and widening counters are now
indexed by function and value. Abstract memory uses a sparse lookup
table. Scheduling retains discovery order.

The [six-pair comparison](../../benchmarks/rewrite/README.md#compact-effects-and-dense-dependency-cells)
found a 56% median analysis reduction with identical facts, diagnostics
and solver statistics. The generated Go C source matched in both modes.
68 scoped Rust tests, Clippy and 60 differential examples passed. This
build still recomputes the fixed point after changing a call route.

## Finite native dispatch

Each [call alternative](research.md#finite-callable-alternatives) has a
semantic target, an implementation and an ordered argument binding.
The physical layout retains the target's logical identity. It stores a
receiver for bound methods. A union of static functions requires only a
discriminant. Choosing between methods on one receiver still requires
distinct alternatives. The physical verifier checks complete ordered
coverage, receiver and default conversions, constructors and return joins.
A call evaluates its target and arguments once. Narrowing a union keeps
a failure guard on excluded tags.

The same dispatch instruction applies to reads, writes and deletion on
multiple concrete classes. The class-side implementation of `__call__`
can bind a concrete receiver independently of instance shadowing.
Single-execution proofs allow comparison of unique function objects.
Repeated definitions with shared default storage are rejected. Arbitrary
descriptors, per-creation method identity, mixed native call targets and
general closure environments remain incomplete.

The 71 Rust tests and Clippy passed. So did 54 differential scripts and
18 package cases with UBSan. The verifier tests include swapped and
missing arms. The optional callback case exposed a conversion that
incorrectly required None in a result already narrowed by a branch.
Go returned 3162 and both policies retained the loop-bounds machine code
identically. SHA-256 hashes of `.text` were
`a714eee92a7ed6cc2a08b7b9840e6a70adccbe947501fa539ca900df7d347fde`
and `d16a419ad7037f5ba77c5d97de14b38e3095091440d5cbf9020d11f0e01324a1`.
The Black source graph at protocol integration had 1,256 unresolved sites
and 1,134 distinct diagnostic lines. Eleven fewer blocks were live.

## Callable definitions and argument packing

Named functions and lambdas now share ty scope lookup, definition-time
defaults and the same five parameter modes. Each call edge records the
binding after evaluation. Collected positional and keyword arguments have
their own abstract allocation roots per implementation. Tuple components,
dictionary key and value layouts, escapes and effects use the existing
aggregate solve. Shape selection can split calls with different pack
lengths. The ABI may omit storage for an unread pack after scanning
instruction operands, edges and terminators. All argument effects remain.
Text keys use the complete UTF-8 slice for lookup, with scanned storage for
borrowed keys. Ordered traversal, unpacking arbitrary `*xs` or `**d` at a
call site, and dynamic environments remain separate work.

74 Rust checks and Clippy passed. 62 scripts and 18 package cases matched
the CPython or explicit wrapping oracle with UBSan. Both Go policies
returned 3162. With the same source graph for unmodified Black, lambdas
alone produced 1,217 unresolved sites and 1,123 distinct diagnostics.
Argument packing brought this to 1,190 and 1,094 respectively, while live
functions went from 298 to 319. This counts reached analysis failures.
Missing paths mean the counts are not a measure of percent compatibility.

## Runtime import origins

The [ty pin](https://github.com/sharifhsn/ruff/commit/e37acbb0eeb6979bac09af6c9f44908a710c7b50)
includes both explicit source origins and direct lexical capture owners.
Both candidate discovery and execution use the resolved origin. The old
compiler rejected the new `runtime-library` fixture when the library and
project were sibling directories. It passed when the library was nested
under the project. CPython and the revised compiler print 42 with the
separate roots. In the Black graph, all 29 unresolved relative imports
disappeared. The total increased from 1,190 to 1,232 sites, 1,130 distinct,
with 341 of 12,216 functions live. Newly reached code includes importlib
bootstrap, regular expression parsing and JSON encoding.

Changing the fork revision took 141 s to build in the edit profile. In
the fork, 186 resolver tests and 115 core tests passed, including script
and imported contexts for the same input, nested nonlocals, shadowing
and class visibility. Blob regeneration and 13 replay checks passed.
Clippy reported existing warnings outside the edited files. A separate
deny-warnings run failed in the annotation and AST dependencies and
in ty's preindex and definition files. The normal scoped fork checks and
pre-commit hooks completed. Imre generated byte-identical Go C source
in each policy before and after this change. Both returned 3162.

## Native lexical cells

The compiler now uses ty's lexical owner relation to build verified
environments, with read, write, delete and identity observations.
Repeated function defaults now persist independently across factory
calls. The runtime checks cover nested functions, argument forwarding
through intermediate environments, sibling mutation, deletion, rebinding,
late-bound comprehensions, recursion and replacing a method after binding.
Implicit class cells, frame reflection, function attributes and arbitrary
expansion at call sites remain incomplete.

An early revision allocated two unnecessary cells for Go comprehensions.
Restricting storage to actual callable boundaries restored byte-identical
generated C for both Go policies compared with `2b89fc148`. Both returned
3162. Black analysis cleared 67 captured-cell errors. With 26 additional
live blocks, there are 1,188 unresolved sites and 1,137 distinct diagnostic
lines. These counts include newly revealed limitations and remain a failure.

77 Rust tests, scoped Clippy, 84 script cases and 20 package cases passed.
The native checks use UBSan and separate Python and wrapping oracles.

### Lexical storage elimination

The pre-emission verifier now guards single-store capture copying. The
[factory measurements](../../benchmarks/rewrite/README.md#closure-storage)
show allocation removal for immutable offsets and one remaining cell for
two functions sharing a counter. There is no change to either generated
Go C file. Both still return 3162. Black analysis still reports 1,188
unresolved sites. 79 Rust tests, scoped Clippy, 84 script cases and 20
package cases passed, including the native UBSan runs.

## One arithmetic selection rule

Layout chooses word, checked, boolean, binary64, exact word or wide
ratio, explicit type failure, or dispatch to typed alternatives. The
emitter consumes the planned path. It asks the same selector for the
projected leaves and for the arithmetic in `pow` and `divmod`. Both
builtins also share the operators' transfer functions. A runtime
negative exponent can now select a floating result from a union.
Mixed `divmod` no longer fabricates a pair of integer slots.

81 Rust tests and scoped Clippy passed. 89 script and 20 package cases
passed, with separate wrapping results and UBSan. The primitive numeric
driver passed 5,646 pairs × 33 checks at O0, O3 and under UBSan. The
complex-number and general user-defined operator paths are incomplete.

## Arithmetic, storage and text boundaries

The range and comprehension [measurements](../../benchmarks/rewrite/README.md#range-and-comprehension-allocation)
use signed endpoints, unsigned distances and exact allocation only for
a materialized immutable range. A comprehension carries a distinct
builder operation. A size hint never invokes a Python method, skips a
filter or fixes the iteration bound. Hints reserve at most 4 KiB.
Targeted tests include wide GMP endpoints, a signed-minimum step, a
growing source list and a huge range whose first evaluation raises.

Module primitives include monotonic clocks, trigonometry and factorial.
The solver proves a word result through 20!, with a wide default path
above it. Wrap64 returns its signed low word. From 66! onward that word
is zero. Negative inputs still fail.

F-string fields from the flat AST now become ordered conversion
operations followed by a join. Native scalar formatting, debug fields,
`str`, `repr`, `ascii`, repetition and concatenation respect byte lengths.
Regenerate `runtime/printable.h` in `crates/imre-codegen` with
`python3.14 -IB tools/printable.py > runtime/printable.h`. The Unicode
16 table comes from CPython's `str.isprintable` over all code points.
Custom formatters, nonempty specifiers and container representations
still need work. The primitive suite and scoped Rust and Clippy checks
passed. Native cases matched CPython or the wrap oracle at O0 and O3
with UBSan. Black analysis still rejects 1,146 sites, 1,103 distinct
diagnostics, with 333 of 12,215 functions reached.

## Fresh caller-owned list results

After `af207e623`, [two list buffers](../../benchmarks/rewrite/README.md#lists-returned-into-caller-storage)
eliminated four allocations per Fannkuch permutation. This is a
representation decision based on the callee's return, aliases across
loop iterations, resize effects, caller dominance and storage width.
The block-parameter availability query now uses the actual defining
block. A previous default pointed every parameter at the entry. Tests
cover an older live result, resizing and storing aliases, a second
caller, false capacity metadata and both sides of a runtime spill.
83 Rust tests, scoped Clippy and 134 native cases passed including
the package suite, CPython comparisons and UBSan.

## Finite bounds for list elements and comparison edges

The list solver accounts for all writers to a fresh allocation, including
aliases in a consumer. An ordered integer comparison further constrains
each incoming value by the other operand on that edge. A post-widening
pass unions contributions from every live predecessor before adding a
finite interval to the next solve. This includes the false branch and
excludes the implicit entry. Two rounds suffice for a list bound that
feeds a counter comparison. Unproved cases keep the general operations.

After these changes the guarded reversal in Fannkuch uses word elements
and both indices fit. The running maximum, outer unbounded counter and
large-input paths still require checked integers. See the
[paired measurements](../../benchmarks/rewrite/README.md#comparison-bounds-across-loop-edges).

## Platform values and version checks

The target catalog describes immutable module data and nested objects.
Imre currently targets the 3.14.5 language and standard library used by
the reference harness on Linux LP64. The platform and language version
pair come from the same program settings as ty. The patch version is
fixed for this release. `sys.implementation.name` is `imre` and its
version uses the Cargo package version. Changing these properties at
runtime, arbitrary platform overrides and complete `sys` remain open.

[Ruff #19894](https://github.com/astral-sh/ruff/pull/19894) describes
inconsistent item and tuple inference.
[Ruff #25608](https://github.com/astral-sh/ruff/pull/25608) separates
the singleton language version from other instances of that type.
Here the catalog keeps ordered field names and values together, with
one object ID per instance. Named access, indexing and unpacking read
the same typed components. Lexicographic tuple comparisons subscribe
to the observed prefix, and an additional input can invalidate the
result. A dynamic comparison only orders the first unequal pair.
Floating-point tuple members with observable NaN identity require
more work.

104 scoped Rust tests, Clippy and six CPython/UBSan cases passed.
Go checked in both policies. Fannkuch returned 30 for input 9 in both.
In the standard-library Black probe, platform data moved analysis from
1,130 unresolved sites to 1,023. Prefix comparisons on tuples reduced
this to 1,019 (979 distinct, 307 of 12,214 functions reached). For
example, Linux avoids the platform discovery fallback in `uuid.py`,
and the version check in `packaging.version` selects the 3.13+ path.
The lower diagnostics count includes newly unreachable paths. Black
still fails analysis.

## Native bound methods over immutable values

String prefix and suffix calls capture the receiver at attribute
lookup. A logical receiver cell feeds the same dependency worklist as
the tuple components, so a later caller can invalidate an early
constant result. The native ABI carries the UTF-8 view directly.
Distinct methods at a call site use the existing target discriminant.
The generated routine selects its comparison window once per call.
Only a failed comparison reaches the next tuple entry and its possible
TypeError. A read-only command-line predicate linked libc and libm.
Custom index protocols and the rest of the string API remain open.

Nine native cases in `tests/rewrite/native.py` cover bound values,
tuple short-circuiting, widening, enormous bounds, both directions and
507 combinations of source and bounds. Run with `--ubsan` and
`--case affix-window` for the bounds matrix alone. The closed Black
analysis with the Python 3.14 library went from 1,019 reports at 979
distinct sites to 972 at 933 distinct sites. Six fewer functions are
reachable after resolving platform gates. Counts depend on what is
reachable and can increase when more code is understood.

## Implicit calls

The semantic optimizer now opens non-handler operations into ordinary
blocks and calls. Type-slot lookup has its own operation. Python
argument binding, target resolution, effects and result flow are shared
with explicit calls. Each finite class arm uses a refined receiver.
Unmatched values retain the original operation. A newly reached method
may change globals, collection contents or another builtin alias.
Re-solve to expose those paths, including calls introduced by `any`
and `all`. The physical verifier independently checks class slots
and return contracts. A method with unstable binding or unsupported
descriptor behavior can still prevent code generation.

The first clients are `__bool__`, `__len__`, `__repr__`,
`__str__` and empty-spec `__format__` in formatted strings. Implicit
lookup ignores instance shadows. Printing evaluates arguments before
converting the first item, then interleaves conversions and writes.
The frontend preserves short-circuit destinations so a condition need
not invoke an effectful truth hook twice. The tests include a truth
method replacing a global alias for `any`, expanding a collection in a
representation method, inherited methods, compound conditions, invalid
returns, and a divergent overflow oracle.

The original float program now runs and gives the exact CPython answer
in both policies. [Measurements](../../benchmarks/rewrite/README.md#float-record-baseline)
show that the rewrite currently retains the full private list.
Black with the Python library reaches 297 of 12,214 functions and has
960 reports at 921 distinct sites. Some functions became unreachable
with the new short-circuit edges. This is a diagnostic sample only.

## Immutable spans and sequence consumers

Imre pins [the same Ruff and ty revision](https://github.com/sharifhsn/ruff/commit/6f31c8133086d8833a88ded314a93d0f5a252fe3)
throughout. Six shared algorithm tests, 1,346 ty Markdown tests and
the changed-file checks passed. The first broad run caught two changed
expectations. Preserve the complete declared method signature, including
buffer parameters, and expect a literal Boolean for the known bytes call.

A binary constant gets its own compact ID and content pool. The solver
can keep a constant through a join with unrelated alternatives, but
using it requires narrowing to its exact kind. Treating a known string
as the only reaching value could otherwise discard a live branch.
The item query now has a single definition used with subscribing reads
in the solver and final reads in the optimizer. This fixed a differential
failure where `sum(bytes)` searched for a heap allocation. The element is
always a Python integer in 0 through 255, regardless of storage.

On the Python 3.14 Black graph the previous 960 reports at 921 distinct
sites became 860 at 819 after byte literals. Resolving the builtin
constructor opened more of base64, hmac and the regex compiler.
The combined change has 875 reports at 834 sites with 303 reachable
functions out of 12,216. All 102 distinct unsupported literal sites
disappeared. This still fails analysis. Bytearray, mutable buffers,
`bytes.maketrans`, class construction, exception handling and other
dependencies remain open.

### Dictionary views and native N-body

Live keys, values and items projections removed all eleven outstanding
`values` lookups on the Black entry graph. The same run now reports
856 issues at 815 distinct sites, with 303 functions reachable out of
12,216. This measures partial analysis, not a working formatter.
Unmodified N-body now produces both CPython energy lines at 10,000
and 200,000 steps. The initial view implementation wins the short process
measurement against Codon but loses the timed computation. See the
[comparison and raw samples](../../benchmarks/rewrite/README.md).

### Protected regions

The Black graph no longer reports the 91 unsupported try statements or
eight unsupported assertions from the earlier run. Analysis reaches
341 functions and 1,425 blocks, up from 303 and 768. It now reports
1,016 issues at 966 distinct sites. This includes newly visible class
bases, platform imports and three raises with explicit causes. This
remains a failing analysis. The safety and idempotence checks in the
unmodified formatter remain mandatory.

### Class observations and narrowing

The Black 26.12.0 probe reaches 359 functions and 1,580 blocks and
reports 931 issues at 872 distinct sites, compared with 1,016 at 966
before these changes. The 54 unresolved native `type` calls, 21
`object` calls and 30 unhandled Ellipsis expressions no longer appear.
The program still fails analysis. Remaining blockers include class
keywords and control flow in class bodies, wildcard imports, missing
native modules, generic aliases and generators.

The 402 single-file CPython comparisons passed. The first package
run exposed an obsolete verifier rule in 22 cases. A source module
has a distinct static identity with an empty runtime payload. Its
import and its parent slot must have that same token. All 24 package
comparisons passed after fixing the verifier. Both suites use both
integer policies at O0 and O3 with undefined behavior checks.

### Lexical identity in ty and Imre

[The fork](https://github.com/sharifhsn/ruff/commit/6886333cd7916427f2e44840c9c3466e468b8b6b)
exposes borrowed named scopes, uses them in ty diagnostics, and supplies
runtime paths for Imre. The core's 116 tests, 1,346 ty Markdown tests
and changed-file checks passed. The [Black graph comparison](../../benchmarks/rewrite/README.md#lexical-metadata-on-the-black-graph)
shows 917 remaining reports at 857 distinct sites. One more function
and five more basic blocks are reachable.

The Imre checkpoint passed 142 Rust tests and strict Clippy, 410
single-file and 25 package comparisons against CPython 3.14.5 at
O0 and O3 with UBSan and both integer policies. The 35 focused
reflection and iterator cases also passed with address checking
added. Leak detection was disabled for the latter run.

### Conditional class namespaces

[The ty binding classifier](https://github.com/sharifhsn/ruff/commit/6b8fe8362fc74481c16fa8b88852a506a3e9c558)
is shared by module references, capture discovery and class lowering.
The fork passed 117 core tests, 1,346 Markdown tests and changed-file
checks. The [paired Black analysis](../../benchmarks/rewrite/README.md#conditional-namespaces-on-black)
still fails. Conditional execution exposed 69 more function definitions
and more unresolved block parameters.

The first targeted run found six failures, including binding a choice
of descriptors, a missing global during class construction, absent
attributes and nested tuple presentation. After fixes, 27 targeted
cases passed including address and undefined behavior checks. Sixteen
comparisons of alternate inputs exercised both outcomes of eight
programs under both policies and at O0 and O3. The Rust suites passed
145 tests and strict Clippy.

The public ty pin also passed the complete 427 single-file and 25
package comparisons at this checkpoint. The eight additional input
variants were covered by the targeted run above.

## Source parameter and control-graph checkpoint

The SSA builder closes the whole function before folding copy components.
Entry parameters and proof-carrying branch projections stay distinct.
Dense renumbering updates call context, exceptional edges, instruction
arguments, terminators and spans together. Later optimization revisions
preserve published IDs. A single iterative graph traversal also computes
loop components and the interprocedural effect order.

154 Rust tests passed, including exhaustive comparison with transitive
closure on all 65,536 directed graphs of order four. Strict Clippy and
all 435 program and 25 module comparisons passed with undefined behavior
checks. [Measurements](../../benchmarks/rewrite/README.md#ssa-copies-on-black-and-the-application-suite)
cover the edit profile, the controlled comparison and executable identity.
Black still stops at analysis.

## Relational list bounds

Successful operations publish domain restrictions through the existing
narrowing infrastructure. Repeated lists, lengths and range steps can now
share an SSA-dependent bound. Dynamic size changes, different receivers,
bypass paths and possible wraparound preserve checks.

159 Rust tests, strict Clippy, all 450 single-file and 25 package
comparisons with UBSan passed. The 15 new comparisons also passed with
ASan and UBSan together. The [application results](../../benchmarks/rewrite/README.md#relational-bounds)
include an instruction reduction without a comparable timing gain.

## Predicated list updates

A late, verified plan decision converts a small conditional update of
a previously read list word into a select. All 160 Rust tests and strict
Clippy passed. The complete UBSan run covered 461 distinct programs
and 25 module cases. A repeated test label hid one new program with
an optional operand. After renaming it, both cases passed together
under ASan and UBSan, bringing coverage to 462 plus 25. The runner
now rejects duplicate literal case names and suite collisions. A
deliberate duplicate was rejected before execution. The 15 bounds
cases and 12 distinct update cases passed with both sanitizers.
[Fannkuch timings](../../benchmarks/rewrite/README.md#same-address-word-stores)
include a 48-round repetition without other compiler or test jobs.

## Synchronous generators and shared ty scope classification

The [ty change](https://github.com/sharifhsn/ruff/commit/4b200d0dcd12c0ea7733ceda1c861e98e1909d6d)
passes 118 core tests and 1346 semantic Markdown cases. It unifies
callable execution kinds and corrects generator lambdas. Imre uses
the same scope information to preserve lazy execution across edits,
unreachable code elimination and cloning. See the [native frame
contract](native.md#synchronous-generator-functions).

170 Rust tests and strict Clippy passed. The full public dependency
build passed 493 single-file and 25 package comparisons under UBSan.
The 31 generator programs also passed both ASan and UBSan together
on the development build preceding the dependency pin. These compare
with CPython 3.14.5 at O0 and O3 under each integer policy.
[Application and Black results](../../benchmarks/rewrite/README.md#synchronous-generator-frames)
cover the unchanged executable matrix and remaining analysis gaps.

## Delegation and structural list formatting

`yield from` now has verified normal and exceptional paths with typed
completion storage. Tests exposed a difference between no possible item
and a real None, a method verifier that expected an impossible conversion
on exhaustion and an invalid throw argument entering the child's handler.
The regression tests retain these cases. Structural list formatting
uses a checked writer and the existing element presentation machinery.

174 Rust tests and strict Clippy passed. All 79 targeted native programs
(31 prior generator cases and 48 new ones) passed ASan and UBSan
together with both policies at O0 and O3. The
[Black and application comparisons](../../benchmarks/rewrite/README.md#delegating-generators)
include the unresolved diagnostic count. This is a selective run.

## Isolated native driver and optional object reuse

`imre-native` can be tested without the Python frontend, type solver
or physical IR. The CLI retains the direct path by default. See
[configuration and guarantees](native.md#local-native-object-cache)
and the [80-triple experiment](../../benchmarks/rewrite/README.md#repeated-native-compilation).

The five unit tests and strict Clippy passed. The native integration
test covers both languages, wide payloads, integer policies, source maps,
new include files, same-size header edits, changed imports, corruption,
a wrapper, concurrent publication and failure preservation. Two real
Callgrind runs passed the source-map checks. All 14 application binaries
compiled through a miss matched direct builds from the preceding commit.

## Lazy maps and application effects

The earlier full run of the delegation checkpoint passed all 541
native and 25 module cases with UBSan. The cursor work adds 43 focused
programs. 184 Rust tests and strict Clippy passed. The first combined
ASan and UBSan run passed 109 iterator cases. All 43 new cases and five
related generator cases passed both sanitizers again after changes to
stop handling and analysis scheduling, in both integer modes at O0/O3.

The [native cursor design](native.md#higher-order-cursors) reuses
ordinary call binding and transitive effects. Unmodified binary trees
now compiles. See the [paired results and regression against the old
compiler](../../benchmarks/rewrite/README.md#lazy-maps-and-binary-trees).
All 14 previous application executables matched the cache checkpoint
byte for byte. Black reaches 361 of 12,367 functions and reports 889
issues, 843 distinct diagnostic lines. The four unresolved map lookups
in collections and textwrap are gone. Newly exposed errors include
tuple construction, eval, ord and a dependent parameter. Full Black
and its equivalence checks still do not compile.

## Readiness across delayed execution

A new negative test caught an incorrect read of an uninitialized global
on public revision `7072e15a5`. A callback invoked through map returned
a zero-derived value instead of raising NameError. The same error
occurred through zip. Another test found that the initial None send
was rejected for a nullable record channel. Both are corrected.

The binding proof and ambient handler propagation now share a query for
the bodies that can actually execute at a site. Defaults are read at
binding. Generator bodies and other lazy callbacks contribute reads at
consumption. A generator receiving an unpublished instance may retain
it. Its future writes give no immediate initialization guarantee.
An unrelated suspension no longer disables every proof in the program.
Take the intersection across all specialized initializers. A missing
implementation, premature observation, possible deletion or absent
assignment still requires a presence check. Generator entry and
delegation test logical None, even for nullable raw pointers, without
invoking truth hooks.

All 13 added cases passed ASan and UBSan under both policies at O0 and
O3. All 187 Rust tests and Clippy passed. [Binary tree measurements](../../benchmarks/rewrite/README.md#readiness-through-specialization)
show a smaller record, with unchanged allocation counts.

## Regions for recursive builders

All 584 program and 25 module checks of the lazy map checkpoint
completed with UBSan. The 130 focused cases at the subsequent
readiness checkpoint passed ASan and UBSan in both integer modes
at O0/O3.

[Typed regions](native.md#caller-owned-record-regions) add a lifetime
certificate shared with the allocation plan. The optimizer also
distinguishes a test against None from a request for the actual identity.
All 191 Rust tests and strict Clippy passed. Nine new programs passed
differential ASan and UBSan checks with both policies at O0/O3.
A separate wrap64 O3 run with leak detection enabled confirmed region
selection and clean exit for chains, branching trees, mutual recursion
and unwinding from a failing initializer after multiple slab allocations.

All 14 previous non-tree executables were byte-identical to the readiness
checkpoint. The unmodified Black graph retains 361 live functions and
889 issues with identical normalized diagnostics to the map checkpoint.
[Tree results](../../benchmarks/rewrite/README.md#caller-owned-records)
include the remaining depth-15 regression against the saved default.

The full integration check at `185aeaac5` passed 606 programs and 25
module scenarios with UBSan at O0 and O3, including both integer policies.
[Successful call reuse](native.md#successful-scalar-calls) then added 18
differential cases, all passing with ASan and UBSan in both policies at
O0/O3. All 196 Rust tests and strict Clippy passed. Boolean results
initially hit an invalid word-to-bool conversion on a cache hit. The
corrected representation now round-trips them. The previous 14 non-tree
binaries are byte-identical and the Black analysis graph still reports
361 live functions and 889 issues.

[Repeated tree measurements](../../benchmarks/rewrite/README.md#reusing-results-of-private-computations)
compare the work against the preceding rewrite, the saved compiler and
Codon. The compiler recovers the saved default's ability to reuse calls
when an unused tuple argument changes. No arbitrary precision argument
or result is truncated to fit a key.

## Shared method binding and signature failures

All 26 Ruff and ty packages in the lockfile, including 12 direct
dependencies, resolve to the [same fork revision](https://github.com/sharifhsn/ruff/commit/d3f33ea23632e7ea91629524f7cdc59784b498fd).
The ty callable query and Imre both use its function descriptor rules.
The fork passed all 1,346 Markdown tests, nine algorithm tests and
changed-file checks. See the [native representation](native.md#function-descriptors)
and [binding tradeoffs](research.md#binding-a-function-is-a-separate-operation).

The descriptor change added 23 differential cases. ASan and UBSan
passed together with both policies at O0/O3 using the local fork.
A later assignment and a shadowed decorator exposed a missing ability
to reject just one alternative at a dynamic call. A negative test also
caught an incorrect attribute error that named a method instead of its
function. Both mechanisms have regression coverage.

The pinned build passed 198 Rust tests. The previous 14 non-tree
application executables remained byte-identical to `dce7767b5`. Black
analysis reaches 367 of 12,371 functions, up from 361. The nine
unresolved classmethod names and two staticmethod names are gone. There
are now 903 issues, 853 distinct diagnostic lines, up from 889 and 843.
Two wrappers still lack an exact set of underlying functions. New paths
reach enum class creation and related dependencies. There are 23
unresolved property names. Native Black is still blocked.

The active Rust suite targets the rewrite crates. A separate attempt at
`clippy --all-targets` on the driver stops at the preserved
`inferred_containers` integration test, which imports the removed
compiler library. Seven files in the old driver tests still use that API.
Their behavioral coverage and the release workflows remain restoration
work. No legacy integration test is counted in the 198.

## Property values and the resolution of module names

The [fork's ty index](https://github.com/sharifhsn/ruff/commit/5a00796626f55dfc5cfd52919f4afabce90c42a4)
now reports possible nested writes independently of the names used
by nested scopes. Conditional and deleted globals, assignments through
imported modules and initial module metadata have differential cases.
The earlier compiler returned `2, 2` for two calls that conditionally
installed a new global `len`. CPython and this revision return `2, 42`.
A second bug went in the opposite direction. An unconditional user
definition of `property` left the builtin in the callee set. Fixing
both required separate lexical and flow proofs.

[Property access](native.md#property-descriptors) now uses ordinary
verified calls. The compact IR test rejected a first draft that widened
every instruction. A separate alias test caught the need for an explicit
name at publication time. The current implementation preserves the
eight-byte operation limit and distinguishes a getter name, the last
assigned name and a copy made before a later assignment. See
[research](research.md#data-descriptors-publication-and-lexical-reachability).

The fork passed 119 core tests and focused pre-commit checks. All 29
new single-file cases passed both integer policies at O0 and O3 under
combined ASan and UBSan with the local fork. A separate two-module
test installs, reads and deletes a builtin override. The pinned build
passed 205 Rust tests, strict Clippy on the rewrite targets, all 30
new CPython comparisons and a two-round Black equivalence self-check.
All 14 application executables remained
byte-identical to the preceding checkpoint, two policies each for Go,
primes, float, N-body, spectral norm, Fannkuch and sum.
The [Black inventory](../../benchmarks/rewrite/README.md#property-access-on-the-black-dependency-graph)
records both coverage gains and new failures.

### Normal-return identity and typed exhaustion

The complete property checkpoint passed 702 CPython comparisons across
the two native suites at O0 and O3 with UBSan and both integer policies.
The next checkpoint preserves actual arguments on successful returns
and carries typed `StopIteration.value` where observed. All 212 targeted
Rust tests, strict Clippy, and the 24 new CPython cases passed. The new
native cases ran at both levels and both policies with ASan and UBSan.
The warm compiler rebuild took 13.88 s on two CPUs. The 14 application
binaries remained byte-identical. See [Black inventory](../../benchmarks/rewrite/README.md#exact-return-values-on-the-black-graph)
for the 37 eliminated diagnostics and remaining limitations.

### Completion through adapted iterators

Nine of twelve initial CPython comparisons reproduced lost completion
values at `4a74520f7`. Ordinary exhaustion, a callback raising a stop
exception, a strict input, and the result of a delegated expression
now have separate contracts. [Typed adapter paths](native.md#typed-completion-through-adapters)
also cover mutable return values. All 18 new cases passed, including
six more for callbacks, repeated use and suspension. The complete
155-case selection of map, generator, stop and delegation tests passed
under ASan plus UBSan at O0 and O3 with both integer policies.
215 Rust tests and strict Clippy passed on the rewrite targets.
Black diagnostics and all 14 application binaries were unchanged.

## Writable function attributes and source documentation

Ruff fork [116557499](https://github.com/sharifhsn/ruff/commit/116557499df96d4c6187bc5f76f3ca29bc49e60b)
adds a borrowed runtime docstring view over the flat AST in ty core.
120 core tests, strict Clippy on that crate and the targeted hooks
passed. One normal-library build caught an accidental reliance on a
dev-only dependency, which is now a regular dependency. The Imre pin
rebuild took 175.21 seconds on CPUs 0 and 4. This cannot be compared
directly with an earlier pin build on differently loaded CPUs.

The Imre graph now distinguishes immutable initial metadata, function
storage, and the receiver of a bound method. Tests caught the builtin
fallback after module documentation was deleted. All 20 new tests passed
with ASan and UBSan and all 26 module cases passed with UBSan, each at
O0 and O3 with both integer policies. 218 Rust tests and strict Clippy
passed on the rewrite targets. All 14 application binaries were identical
to the preceding checkpoint. The [graph comparison](../../benchmarks/rewrite/README.md#observed-function-fields)
records 930 issues, 877 distinct. The 31-getter decorator case still
needs a way to represent a receiver wider than the finite choice budget.

### Widened inputs and helper integration

The 31-getter case now compiles. Small callees with a widened parameter
can use the original argument values under a lexical function guard.
The [Black comparison](../../benchmarks/rewrite/README.md#calls-with-a-widened-input)
shows a reporting effect from new block boundaries. All 2,749 unresolved
rows have matching keys. Black still fails analysis.

221 Rust tests and strict Clippy passed on the rewrite targets. The seven
new differential fixtures passed at O0 and O3 with both integer policies
under ASan and UBSan, including named argument side effects, mutation
through aliases, exceptions, and a newly discovered global writer during
string conversion. The 14 application binaries matched the previous
checkpoint byte for byte.

## Reflective operations with a closed set of names

`getattr`, `hasattr`, `setattr` and `delattr` use the same semantic
operations, accessors, function storage, and observable effects as direct
access. Literal alternatives use at most eight names and inspect up to
64 incoming copy edges. Missing attributes, inheritance and caller
exception state have differential coverage. Open strings and arbitrary
attribute hooks are still unsupported.

A first sanitizer run failed on names swapped by tuple assignment. The
copy graph now handles an exact tuple projection and shares the same
proof with integer update analysis. 31 fixtures passed against CPython
3.14.5 under ASan and UBSan at O0 and O3 with both policies. All 224
rewrite Rust tests and strict Clippy passed. Twelve of the fourteen
application binaries were unchanged. The only change to the generated
Go source in both modes was the Python 3.14 diagnostic for writing a
field on None. Both executables returned 3162. The
[Black graph](../../benchmarks/rewrite/README.md#attribute-lookup-on-the-black-import-graph)
has 977 diagnostics and exposes unresolved platform capabilities.

## Typed wildcard imports

The shared ty query supplies ordered explicit exports from the flat tree.
A semantic import subscribes to new public names for implicit exports
and to the individual global slots. Source presence flags govern actual
copies at each import. Explicit names preserve order, private names and
partial writes on failure. The export proof rejects dynamic declarations,
module hooks, mutable aliases and unresolved explicit cycles. Native
wildcard providers remain open. Module binding elimination now preserves
the builtin fallback when reflective deletion can expose it later.

The fork passed 123 core tests and strict Clippy. Imre passed 227 rewrite
Rust tests and strict Clippy on the rewrite targets. The 51 module
fixtures passed against CPython 3.14.5 with ASan and UBSan at Python O0,
Python O3 and wrap64 O3. Another 86 attribute, binding and inlining
fixtures passed with UBSan. The fourteen benchmark executables across the
two policies were byte-identical to the pre-change builds.
The [Black inventory](../../benchmarks/rewrite/README.md#wildcard-bindings-on-the-black-import-graph)
now reaches 681 functions and reports 1,673 issues. The formatter cannot
yet be built.

## Literal joins and tuple membership

Two distinct interned strings or bytes can now survive a join. Their
pool follows the kind, with cross-pool joins and a third distinct value
widening to unknown. Singleton projections still require an exact ID.
Only a unanimous comparison can prune control flow. This retains the
88-byte ceiling on a 64-bit fact. Membership in a fixed tuple compares
each typed component in order and short circuits. Folding stops at an
unknown comparison. Cases requiring custom rich comparison or provenance
for two possible NaNs remain unsupported.

The [measured Black graph](../../benchmarks/rewrite/README.md#bounded-literal-choices-in-module-guards)
shows the effect on imported entry points. The fourteen application
executables stayed byte-identical. All 229 rewrite Rust tests and strict
Clippy passed on the rewrite targets. New sanitizer differentials against
CPython 3.14.5 cover module metadata after deletion and reassignment,
overlapping and widened choices, tuple evaluation order and membership.

## Native module declarations

`python3.14 -IB tests/rewrite/stdlib.py --compiler PATH --ubsan` checks
the real `ast.py` and all 126 native classes and four flags. The 131
lines matched CPython 3.14.5 at O0 and O3. Nine module cases and seven
arena tests passed. Immediate presence survives later potential deletion
until a possible callback. Unmodified `ast.parse` now reaches the missing
`compile` builtin. Native AST construction and traversal remain open.
