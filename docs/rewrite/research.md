# Design investigation

These are design inputs, checked against source, papers and change history
before replacing the frontend or IR. Linked PRs include proposals and bug
reports. An open or rejected patch is evidence of the problem and tradeoffs,
never a claim that a project ships the proposed solution.

## Choosing the boundary of the IR

**Codon.** [Capture analysis](https://github.com/exaloop/codon/blob/e0cf82cc62ac48e70a458a2d4c6886410482be51/codon/cir/analyze/dataflow/capture.cpp#L42)
and [#33](https://github.com/exaloop/codon/pull/33) separate escape via a return, another argument
and external state. Keep that distinction. `a.children.append(b)` gives a
path from `a` to `b` even when neither leaves this caller. A Boolean
“captured” loses the ability to free a group. Version
[e0cf82c](https://github.com/exaloop/codon/tree/e0cf82cc62ac48e70a458a2d4c6886410482be51)
also has [member narrowing](https://github.com/exaloop/codon/blob/e0cf82cc62ac48e70a458a2d4c6886410482be51/codon/parser/visitors/typecheck/narrowing.cpp).
[#892](https://github.com/exaloop/codon/pull/892) illustrates the difference between a local variable
and a path with a mutable prefix. History matters here. [f2e65832](https://github.com/exaloop/codon/commit/f2e65832)
corrected assumptions about temporary identities in capture analysis.
[5cc2834c](https://github.com/exaloop/codon/commit/5cc2834c) reduced
reaching-definition storage. Use body-local dense IDs and sparse dependencies
across bodies. Preserve high-level loops and methods, avoiding the temptation
to infer Python lifetime or integer semantics from Codon's narrower model.

**Ruff and ty.** Micha Reiser's [flat AST proposal](https://github.com/astral-sh/ruff/pull/29817)
uses four-byte edges, a builder and separate location storage. The PR
reports gains for lint and increased instruction-cache pressure for the
formatter. Recovery during failed patterns, moving subtrees and clients
which owned nodes complicate a purely mechanical conversion. Only measure
our workload on the [actual fork](https://github.com/sharifhsn/ruff/blob/591ce9d856ba5c02ddc33de5245d77cdc51380cf/crates/ruff_python_ast/src/arena/mod.rs#L85).
Use one owner per file revision. An ID is meaningless across replacement
of its arena. Consume that syntax directly, preserve diagnostic spans,
and give an observable Python `ast` object a separate, lazy identity when
required. A user's Python AST may mutate. The parser's tree must stay
immutable. Share the underlying rows until semantics require an overlay.

The [index API](https://github.com/sharifhsn/ruff/blob/591ce9d856ba5c02ddc33de5245d77cdc51380cf/crates/ty_python_core/src/lib.rs#L86)
exposes scope-level facts that can remain unchanged after a file edit.
[Salsa](https://salsa-rs.github.io/salsa/reference/algorithm.html) supports backdating equal results. Use those for names
and binding evidence. In [#29648](https://github.com/astral-sh/ruff/pull/29648) (proposal) and
[#30010](https://github.com/astral-sh/ruff/pull/30010) (merged) loss of cycle evidence and the need for
a bounded sticky cutoff are concrete hazards. Do not overload a type
checker's `Any` or cycle recovery with an allocation proof. Place immutable
semantic bodies and summaries at the query boundary. Solve each mutually
dependent region internally. Adding a Salsa key to every value use would
duplicate the hot dependency graph and retain transient states. Revisit an
index extension when a measured missing fact is intrinsically lexical.

**Julia, Zig and SSA.** [Julia's IR](https://github.com/JuliaLang/julia/blob/cab7ded6af95e9481af7f2bd30da9bce1ef9ed4e/Compiler/src/ssair/ir.jl#L305) and [its SSA
documentation](https://docs.julialang.org/en/v1/devdocs/ssair/) separate instruction streams, types and
locations, and use Pi nodes and Upsilon/PhiC for path facts and exceptions.
[Zig AIR](https://github.com/ziglang/zig/blob/18ce961fca33704095d3d09ddbc34703164812d0/src/Air.zig#L22) puts uncommon operands in extra data.
[InternPool](https://github.com/ziglang/zig/blob/18ce961fca33704095d3d09ddbc34703164812d0/src/InternPool.zig#L240) makes the cost of concurrency and interning
visible. Use per-body arrays, intern structural keys, and favor block
arguments over multiple kinds of phi instructions. [Braun et al.](https://pp.ipd.kit.edu/uploads/publikationen/braun13cc.pdf)
give a direct construction with incomplete phis for unsealed loops. Keep
the environments or parameters needed by each edge, simplify trivial joins
only after all predecessors are known. A discarded switch case still altered
liveness in [#24433](https://github.com/ziglang/zig/pull/24433). [#25594](https://github.com/ziglang/zig/pull/25594) (closed without
merging) shows why concatenation optimization must respect array semantics.
[#18814](https://github.com/ziglang/zig/pull/18814) made invalidation opt-in while its bookkeeping cost
was investigated. Measure bytes per instruction and dependency edge, along
with invalidation fanout.

## Choosing the solver and specialization discipline

[Abstract interpretation](https://www.di.ens.fr/~cousot/COUSOTpapers/publications.www/CousotCousot-POPL-77-ACM-p238--252-1977.pdf) gives an order on approximations,
transfer, convergence and widening. A finite native machine type alone
gives an impractically long chain. Widen changing bounds locally on feedback,
with exact alternatives for small sums, deterministic budgets and sticky
top. [Reps, Horwitz and Sagiv](https://research.cs.wisc.edu/wpis/papers/popl95.pdf) exploit distributivity and finite
facts to match calls and returns. A pair of independently possible operands
can produce a result neither path produces separately. Our intervals and
heap products do not generally distribute over union. Use finite contexts
and summary dependencies, reserve pure reachability for the distributive
parts. Never let two calls share a return *proof* without joining their
inputs.

[Julia's inference](https://github.com/JuliaLang/julia/blob/cab7ded6af95e9481af7f2bd30da9bce1ef9ed4e/Compiler/src/abstractinterpretation.jl#L671), [backedges](https://github.com/JuliaLang/julia/blob/cab7ded6af95e9481af7f2bd30da9bce1ef9ed4e/Compiler/src/typeinfer.jl#L185) and
[effect domains](https://github.com/JuliaLang/julia/blob/cab7ded6af95e9481af7f2bd30da9bce1ef9ed4e/Compiler/src/effects.jl#L6) show how to preserve argument-sensitive
information while limiting recursive growth. [The language paper](https://arxiv.org/pdf/1209.5145)
and [groundedness analysis](https://arxiv.org/pdf/2109.01950) explain why a predictable return
type alone leaves internal dispatch. Specialize when it removes an actual
unknown operation. Resist inlining a whole call tree for one stable result.
[#54323](https://github.com/JuliaLang/julia/pull/54323) improved convergence on cycles, then
[#64716](https://github.com/JuliaLang/julia/pull/64716) showed that one component-wide merge misses
per-frame overrides. Iterate individual edges inside a component.
[#65048](https://github.com/JuliaLang/julia/pull/65048) (unmerged) explored keeping unchanged arguments
under a recursion limit. Separate axes make this possible without assuming
all arguments remain precise. An AOT binary cannot count on a JIT to repair
a mistaken inference.

[MLIR](https://arxiv.org/pdf/2002.11054) supports semantic levels and explicit legality at conversion.
Its [solver](https://github.com/llvm/llvm-project/blob/55439dfae4e450ebf04a21898cdaff7a7ae6efa1/mlir/include/mlir/Analysis/DataFlowFramework.h#L159) associates dependencies with anchors,
including [sparse value propagation](https://github.com/llvm/llvm-project/blob/55439dfae4e450ebf04a21898cdaff7a7ae6efa1/mlir/include/mlir/Analysis/DataFlow/SparseAnalysis.h#L103). LLVM's
[Attributor](https://github.com/llvm/llvm-project/blob/55439dfae4e450ebf04a21898cdaff7a7ae6efa1/llvm/include/llvm/Transforms/IPO/Attributor.h#L17) records dependencies and handles failure to
converge. Use a common queue and typed columns. Publish assumptions only
through a checked guard, declared policy or converged proof. A direct call
can still invoke callbacks ([#237632](https://github.com/llvm/llvm-project/pull/237632)). The open
[#226086](https://github.com/llvm/llvm-project/pull/226086) and [#250639](https://github.com/llvm/llvm-project/pull/250639) illustrate
result arity and region-exit corner cases. Make normal, unwind, exhausted
and resume edges independently verifiable. Two small purpose-built IR
levels meet these needs without requiring an MLIR toolchain to edit the
solver. [MemorySSA](https://llvm.org/docs/MemorySSA.html) suggests sparse clobber links, and
[bufferization](https://github.com/llvm/llvm-project/blob/55439dfae4e450ebf04a21898cdaff7a7ae6efa1/mlir/docs/Bufferization.md#L43) distinguishes alias from equivalence.
A possible overlap blocks some rewrites. It cannot authorize in-place reuse.

**Partial evaluation.** In [RPython translation](https://rpython.readthedocs.io/en/latest/translation.html) and the
[annotator](https://github.com/pypy/pypy/blob/19a27c1d1dc7eb6fd84aeb49e6f36876cd1425d2/rpython/annotator/annrpython.py#L36), an operation blocked on missing information
can be revisited through explicit dependencies. The [tracing optimizer](https://github.com/pypy/pypy/blob/19a27c1d1dc7eb6fd84aeb49e6f36876cd1425d2/rpython/jit/metainterp/optimizeopt/virtualize.py#L20)
keeps virtual objects until their values must escape. [#6001](https://github.com/pypy/pypy/pull/6001)
records failures involving unrolling and virtualizables. A tracing JIT
can materialize state at a side exit. Ahead of time we must prove every
observer is covered or emit the residual native case, including cleanup
on exceptions. Open Python execution is outside this architecture.

[OCaml Flambda's model](https://ocaml.org/manual/5.3/flambda.html), [inlining policy](https://github.com/ocaml/ocaml/blob/77027fddf98cbdf351eb214077d98346259b3c89/middle_end/flambda/inlining_decision.ml#L50),
[closure unboxing](https://github.com/ocaml/ocaml/blob/77027fddf98cbdf351eb214077d98346259b3c89/middle_end/flambda/unbox_closures.ml) and [Flambda 2 flow analysis](https://github.com/oxcaml/oxcaml/blob/d820faa344346e8bfbaa127abdb75b628606ac03/middle_end/flambda2/simplify/flow/flow_analysis.ml#L75)
separate knowledge of a closure environment from cloning its code. Retain
known targets and bound receivers through wrappers and model both return
and exception continuations. Charge growth against eliminated calls, tests
and allocations. In the open [#8958](https://github.com/ocaml/ocaml/pull/8958) reconstructing a matched
block raises physical identity questions. [#15156](https://github.com/ocaml/ocaml/pull/15156) (open)
highlights evaluation order during allocation. In Python, evaluating
two arguments in a different order or reusing a tuple can be directly
observable. A residual call is preferable to losing an effect.

## Establishing lifetime evidence

[Rust MIR's framework](https://github.com/rust-lang/rust/blob/8fa4b7bfca30a67e44bb3fd5bb0ce33099975313/compiler/rustc_mir_dataflow/src/framework/mod.rs#L87) computes entry states to convergence
and supports replay inside blocks. Its [borrow analysis](https://github.com/rust-lang/rust/blob/8fa4b7bfca30a67e44bb3fd5bb0ce33099975313/compiler/rustc_borrowck/src/dataflow.rs#L148),
[drop elaboration](https://github.com/rust-lang/rust/blob/8fa4b7bfca30a67e44bb3fd5bb0ce33099975313/compiler/rustc_mir_transform/src/elaborate_drops.rs#L27) and [Polonius rules](https://rust-lang.github.io/polonius/rules/loans.html) make
invalidation, initialization and killing a loan distinct. [#98981](https://github.com/rust-lang/rust/pull/98981)
clarifies dataflow terminology. [#35608](https://github.com/rust-lang/rust/pull/35608) was closed without
merging, with disappointing optimization results despite plausible MIR
transformations. Require measured incremental benefit above LLVM. Borrow
inference here cannot impose an affine source language on Python.

[Swift SIL](https://github.com/swiftlang/swift/blob/6228f6664b2322eb531f7f50b416650618600585/docs/SIL/SIL.md#L58), [value kinds](https://github.com/swiftlang/swift/blob/6228f6664b2322eb531f7f50b416650618600585/include/swift/SIL/SILValue.h#L150) and
[the OSSA verifier](https://github.com/swiftlang/swift/blob/6228f6664b2322eb531f7f50b416650618600585/lib/SIL/Verifier/SILOwnershipVerifier.cpp#L222) keep ownership constraints explicit
through optimizations. [#34452](https://github.com/swiftlang/swift/pull/34452) documents forwarding uses.
In [#87915](https://github.com/swiftlang/swift/pull/87915) a direct producer check missed guaranteed
values forwarded from local borrows. Track origin through projections,
join arguments, and forwarded returns. Require a valid root through *every*
last use and consider both re-entrant destruction and source writes.
Failing this test should cost one retained owner, never a dangling pointer.

[mypyc's native types](https://github.com/python/mypy/blob/1498dd3a726e4c955c6e099cb8902cd6f6776b86/mypyc/ir/rtypes.py#L59), [dataflow](https://github.com/python/mypy/blob/1498dd3a726e4c955c6e099cb8902cd6f6776b86/mypyc/analysis/dataflow.py#L94) and
[late RC insertion](https://github.com/python/mypy/blob/1498dd3a726e4c955c6e099cb8902cd6f6776b86/mypyc/transform/refcount.py#L1) demonstrate edge-sensitive cleanup. The
runtime can rely on CPython, while Imre must supply the native contract.
[#22426](https://github.com/python/mypy/pull/22426) shows that materializing a set per operation can
dominate large functions. [#22421](https://github.com/python/mypy/pull/22421) guards overflow even in
low-level container allocation. The open [#22721](https://github.com/python/mypy/pull/22721) considers
proving acyclicity of native classes. A field type alone cannot exclude
a back edge through a container, closure or exception.

[Counting Immutable Beans](https://arxiv.org/pdf/1908.05647) uses borrowed parameter inference
and reuse after a uniqueness check. [Perceus](https://www.microsoft.com/en-us/research/wp-content/uploads/2020/11/perceus-tr-v4.pdf) derives precise
RC with explicit control flow, drop specialization and reuse. Preserve
the edge calculus. Reject unconstrained reuse on mutable graphs, escaping
views, identity observations, weak references or finalizer callbacks.
Uniqueness at one instruction says little about a subsequent Python call.
Plan the region first, then insert and verify the necessary owners.

## Constraints outside the solver

[LLVM undefined behavior](https://llvm.org/docs/UndefinedBehavior.html) rules out emitting a poison-producing
operation and hoping a later selection, branch or overflow check makes it
safe. Explicitly separate exceptional operands before division, shifts and
partial conversions. Relaxation changes language semantics only at named
policy points. A wrapping integer option does not authorize overflow in
allocation sizes, indices, source positions or object metadata.

The [development study](../iteration.md) records the Ohm toolchain mismatch
and a selective test history. The strongest idea to take from a fast
feedback tool is to measure edit-to-diagnostic across the actual crate
boundary. Cost includes dependency invalidation, linking and any repeated
analysis. Keep kernel tests runnable without a parser, host LLVM library
or native runtime. Use a single controlled Cargo target per profile, publish
raw invocation fingerprints and inspect failures. A copied compiler binary
without provenance is unsuitable evidence for a performance decision.

[Decision and adversarial review](architecture.md)

## Native expansion decision

Use Clang as an LLVM builder through a restricted typed C serialization
of the physical plan. This delegates platform calling conventions, register
aggregates, debug locations and sanitizer instrumentation to Clang. The cost
is parsing generated C, which needs timing against direct LLVM construction.
Every source effect has a sequenced SSA instruction. Never embed an unevaluated
source expression as a C argument. Emit unsigned modular operations, explicit
guards and [checked arithmetic](https://clang.llvm.org/docs/LanguageExtensions.html#checked-arithmetic-builtins).
[LLVM 251343](https://github.com/llvm/llvm-project/pull/251343) explores
loop bounds derived from incoming edges. Imre cannot require that optimization
for correctness. The [masked division review](https://github.com/llvm/llvm-project/pull/251004)
objects to exposing poison even for masked lanes. Inspect emitted LLVM and
use [UBSan](https://clang.llvm.org/docs/UndefinedBehaviorSanitizer.html).

For the first Linux implementation use GMP for arbitrary-precision results
behind checked small arithmetic. [Lean 16014](https://github.com/leanprover/lean4/pull/16014)
is an open proposal for checked repeated squaring. Avoid computing an unused
last square. Keep the slow path for signed Python results and preserve
negative-exponent semantics, which differ from Lean naturals. Prefer the
established parser for large values until a profile justifies alternatives
like the open [decimal conversion proposal](https://github.com/leanprover/lean4/pull/17417).

Use Boehm GC for the subset of escaping or cyclic managed allocations
without observable finalization. [Codon's runtime](https://github.com/exaloop/codon/blob/e0cf82cc62ac48e70a458a2d4c6886410482be51/codon/runtime/lib.cpp#L482)
distinguishes scanned and pointer-free memory. [BDWGC 80](https://github.com/bdwgc/bdwgc/pull/80)
discusses memory regressions while changing thread-local allocators.
Stay with the [public interface](https://www.hboehm.info/gc/gcinterface.html).
Atomic memory can be uncleared and must never contain live pointers.
[GMP's custom allocation contract](https://gmplib.org/manual/Custom-Allocation.html)
explicitly allows internal pointers. Its allocations require scanning,
must succeed or terminate and need hooks installed before the first GMP use.
This is a process-wide contract for standalone programs. Do not silently
apply it to an embedded host or another allocator's objects. Related
[Codon 812](https://github.com/exaloop/codon/pull/812) discusses symbol
isolation in JIT hosts. Weak references, prompt finalization, foreign roots
and unregistered threads require further lifetime machinery. Check runtime
dependencies independently for purely scalar programs.

## Which module bindings need shared storage?

[ty's treatment of nested writes](https://github.com/astral-sh/ruff/pull/31143)
separates visibility from class membership. Writing a global in a method
does not define a field. A class may also read a module name before binding
a class-local name with the same spelling. And an enclosing function's
cell trumps ordinary global lookup. [Class scope in generic aliases](https://github.com/astral-sh/ruff/pull/29915)
illustrates why walking raw parents by name can get even a simple
unqualified load wrong. Reuse ty's visible ancestor and declaration rules.

[Reaching definitions](https://github.com/astral-sh/ruff/pull/28422)
carry information about absence and completeness. [Deferred evaluation](https://github.com/astral-sh/ruff/pull/29685)
also affects which definition may reach a read. Deriving a final value
or definite initialization directly from the file symbol table would
conflate lexical lookup and execution order. Keep the new Salsa query
lexical. Use sorted names as its result so unrelated row numbering changes
do not propagate as changes to the set. The call graph, memory effects
and liveness stay in Imre, where the entry and policy are known.

The [implementation in ty](https://github.com/sharifhsn/ruff/commit/e793e7ab155be35c8f5d569eaf187df9fd4ea1fe)
uses the same indexed flat rows and scope runs as other place queries.
A first attempt classified every method definition as a possible module
read because ty records a use for overload discovery. The class lookup
test caught that. Looking up actual name expressions in the indexed
class runs excludes synthetic identifier uses and member ordinals. No
per-symbol bits or serialized index fields were added. This is conservative
for class reads dominated by a class-local assignment. Reflection on a
module namespace will need additional exposure of bindings, even those
with no lexical reads in other scopes.

## Loop demand and observable work

[Julia #19543](https://github.com/JuliaLang/julia/pull/19543) discusses
the observable effects of short-circuiting operations on generators. A
syntactically plausible replacement of a count with a search can suppress a
later exception, mutation or advancement of a shared iterator. Imre needs
positive proofs of totality, purity and private iteration even if the sole
consumer tests against zero.

[LLVM #162281](https://github.com/llvm/llvm-project/pull/162281) captures
a domain trap in dependence analysis. A local no-overflow property does
not license monotonicity on an entire iteration space. Imre proves
direction over **all** live backedges and in wrap64 also bounds the
accumulated distance before choosing a layout. Crossing the sign bit is
safe for this demand. Returning to zero is not.

[LLVM #195027](https://github.com/llvm/llvm-project/pull/195027) explores
speculative hoisting of invariant bound loads with alias guards and where
to put versioning relative to vectorization. [LLVM #231205](https://github.com/llvm/llvm-project/pull/231205)
uses a profitability heuristic and excludes convergent cases when
specializing likely trip counts. Imre presently requires one immutable
range value and a nonescaping cursor. It never guesses a mutable bound
or clones an arbitrary body. The only new branch is on a backedge that
can actually move the reduction away from zero. The extra branch can
still cost time on inputs where the test always fails.

## Presence before publication

[mypyc #12600](https://github.com/python/mypy/pull/12600) removes
definedness tests for attributes assigned on every initializer path.
The review's key counterexample is a constructor calling a method that
reads an attribute before the assignment. Stopping when a method can
see the instance is conservative and loses common helper calls.
Requiring construction through an initializer can also change copying
semantics. Imre checks each **reachable allocation** and summarizes
direct helper calls with a single path for the unpublished object.
A future copy or deserialization primitive needs its own proof.
[The value type discussion](https://github.com/python/mypy/pull/17932)
also highlights the need to keep identity separate from layout.

[Julia #57222](https://github.com/JuliaLang/julia/pull/57222) tracks
partial initialization through a field store. The review notes the
limit of frame-local inference across wrappers. Track fields independently
and distinguish possible aliases from certain aliases at merges. Through
a possible alias a read matters, but a write cannot establish presence.
[ty #27410](https://github.com/astral-sh/ruff/pull/27410), closed without
merging, illustrates order dependence for implicit attributes, class
overrides and guarded writes. Imre derives storage facts after all reachable
effects and targets converge. A type prediction alone cannot establish
that storage is initialized or that lookup bypasses a descriptor.

## Source imports

The frontend uses the runtime mode of ty's resolver to find implementations.
[ty #22106](https://github.com/astral-sh/ruff/pull/22106) extracted resolution
from semantic checking. [#28201](https://github.com/astral-sh/ruff/pull/28201)
reuses ordinary import resolution in namespace-aware enumeration. Preserve
this boundary. A query over statements gives absolute candidate names.
Resolving them against declared search roots tracks filesystem dependencies,
including misses. The compiler does not load stubs as executable code.

The `available_submodule_attributes` discussion in
[ty](https://github.com/sharifhsn/ruff/blob/3efc803316d80dace37d3d7ecb75dd1a90f52114/crates/ty_python_semantic/src/types.rs#L13233)
is essential. A package can re-export a function with the name of a child
module. Treating every from-list item as a module would force the wrong
answer. The [new query](https://github.com/sharifhsn/ruff/blob/3efc803316d80dace37d3d7ecb75dd1a90f52114/crates/ty_python_core/src/import_targets.rs)
keeps possible children separate. It does not change the meaning of
`SemanticIndex::imported_modules`. At runtime Imre probes the package
binding before executing a possible child. A mixed function and module
slot still needs finer versioning. [ty #28972](https://github.com/astral-sh/ruff/pull/28972)
shows the cost of expanding wildcards and the importance of proving
that an explicit export list was never mutated.

[mypyc #14917](https://github.com/python/mypy/pull/14917) considers
batching imports and rejects moving imports across source statements.
[#17979](https://github.com/python/mypy/pull/17979) illustrates a
relative import in a package initializer. [#21101](https://github.com/python/mypy/pull/21101)
reduces shim loading, but [#21887](https://github.com/python/mypy/pull/21887)
had to restore synchronization formerly supplied by the Python import
machinery. Imre emits direct single-threaded initialization guards. Adding
concurrency will require per-module synchronization, coordination for
cyclic imports and cleanup on caught initialization failures.

## Closing recursive effects

[Julia #54323](https://github.com/JuliaLang/julia/pull/54323) highlights a
distinction between uncertainty about termination and other effects.
The review questions relaxing conservative bits without converging the
cycle first. [Julia #56551](https://github.com/JuliaLang/julia/pull/56551)
explains why the optimizer needs complete call graph information at cycle
completion. [ty #21722](https://github.com/astral-sh/ruff/pull/21722)
illustrates that sorting diagnostics cannot repair an unstable solve.

Imre's target and memory transfers currently do not prune exceptional
edges using tentative effects. Accumulate possible local observations
while discovering values and targets. Collapse the resulting call graph
into strongly connected components, then close observations in callee-first
order. Each component shares one sorted immutable slice. This is exact for
a union of possible effects. It cannot establish termination, determine
whether a write occurs on all paths or decide which exceptions a handler
catches. A future transfer consuming effects must subscribe to that fact
or operate on a fresh revision after closure.

## Source roots and the import registry

[ty #19128](https://github.com/astral-sh/ruff/pull/19128) discusses
`types`, which can already be present in CPython's registry at startup.
[#21731](https://github.com/astral-sh/ruff/pull/21731) distinguishes
availability checks from import resolution and [#24980](https://github.com/astral-sh/ruff/pull/24980)
covers hazards of treating a local `typing.py` as the standard module.
Use the resolver's real standard-library root for source and keep its
protections. Appending the same path as another project directory loses
both module classification and some definitions.

[CPython 3.14 collections](https://github.com/python/cpython/blob/v3.14.5/Lib/collections/__init__.py)
registers an implementation module under another qualified name.
An import can succeed even with no implementation file under the alias.
The registry is a mutable mapping, distinct from the package's attributes.
Imre models a literal alias using a logical place with presence and source
order. Static module identity does not establish that a binding has been
published yet. Waiting for the value fixed point avoids diagnosing a
missing name just because a dependent initializer is later in the queue.

## Runtime classes and ancestor order

[ty #28172](https://github.com/astral-sh/ruff/pull/28172) fixes an override
missed when two generic specializations appeared as separate parents.
The merge must compare runtime class identities and retain the first
specialized payload. [#25703](https://github.com/astral-sh/ruff/pull/25703)
illustrates an earlier attempt to shorten the lifetime of stored generic
MROs. [#30908](https://github.com/astral-sh/ruff/pull/30908) explains when
an ordering can be reused across generic applications. [#31094](https://github.com/astral-sh/ruff/pull/31094)
tested a shared index buffer. That saved 0.09% of instructions while
slowing the full SQLAlchemy check by a median 5.4% over 24 pairs. Keep
the original merge and the shortcut for already ordered candidates.

The [fork](https://github.com/sharifhsn/ruff/commit/2d95cb2ed8c6129a924bbc2408aa6ba3fe6312a9)
extracts this kernel into `ty_mro`. ty supplies its runtime identity
projection. Imre passes the class IDs discovered by the value solver.
No annotation database or parser dependency is needed to compute a
linearization. A source declaration is a usable identity only if its
definition executes at most once. A source name alone cannot identify
the object bound to a base expression. [ty #22291](https://github.com/astral-sh/ruff/pull/22291)
also separates classes from their defining syntax.

[Codon #715](https://github.com/exaloop/codon/pull/715) and
[the virtual call table](https://github.com/exaloop/codon/blob/e0cf82cc62ac48e70a458a2d4c6886410482be51/codon/parser/visitors/typecheck/vtable.cpp)
show why the compiler must retain both the class that supplies a method
and the receiver's concrete class. A later definition can change which
calls require runtime selection. [ty #26678](https://github.com/astral-sh/ruff/pull/26678)
and [#26688](https://github.com/astral-sh/ruff/pull/26688) examine
unproven writes and descriptors. Retain lower-priority reads until a
higher-priority binding is proven present. Check for hooks on the raw
descriptor value before using the result of binding.

## Choosing and verifying call contexts

[LLVM #219269](https://github.com/llvm/llvm-project/pull/219269)
shows a branch becoming reachable after specialization, exposing a
missing lattice entry. Changing a call edge can change both dataflow and
reachability. Imre starts the new revision from bottom, including abstract
memory. A shape can motivate a copy. It cannot prove what reaches that
copy. [LLVM #245175](https://github.com/llvm/llvm-project/pull/245175)
demonstrates a budget overrun from division rounding down. Charge the
whole recursive group, in integer rows, before redirecting a single call.

[Julia #64120](https://github.com/JuliaLang/julia/pull/64120) discusses a
recursion limiter that missed a useful cached result. Reviewers questioned
a new numerical heuristic. Use actual cycles to identify recursive calls,
widen changes inside a cycle and pin each external specialization to its
own copy of the component. Growth limits affect precision, never the
meaning of operations. For now the cost model bounds IR work. It makes
no prediction about machine-code size.

[OxCaml #7109](https://github.com/oxcaml/oxcaml/pull/7109) documents a
case where lifting direct calls lost the specialization otherwise exposed
by inlining a wrapper. A callee can have useful versions even if the
actual wrapper argument is initially unknown. Revisit forwarding calls
after solving the new graph. Reuse the version for the same declaration
and input shape. Keep declaration-owned defaults shared, including when
the original implementation no longer has any callers.

## Iterator limits and affine updates

[Rust #149495](https://github.com/rust-lang/rust/pull/149495) restores
an upper bound on filtered counts that LLVM can lose. The essential
condition is a guarantee on successful steps. CPython's
[islice discussion](https://github.com/python/cpython/pull/145333) and
[iteration changes](https://github.com/python/cpython/pull/128637)
illustrate why a length hint, sharing a container, and sharing an iterator
have different semantics. A private list cursor can keep advancing while
the list grows. Its index still has a signed size limit. A Python range
can exceed that limit. Its distinct items give a bound when their proven
span is small enough.

[LLVM #208581](https://github.com/llvm/llvm-project/pull/208581) studies
the predicate needed to make a final stride safe. [#154982](https://github.com/llvm/llvm-project/pull/154982)
discusses cyclic recurrences in narrow arithmetic. [#240807](https://github.com/llvm/llvm-project/pull/240807)
exposes a circular dependency between loop guards and range sharpening.
Derive Imre's bounds from a completed conservative solve. Count successful
steps separately from header evaluations, analyze an acyclic iteration,
include every live path back to the header, and bound each temporary
before choosing its representation. Exclude wrapping arithmetic from
this refinement. The previous zero-demand shortcut keeps its independent
proof for unsigned distances in the wrapping policy.

## Solving large effect sets

A profile of the Black package plus CPython library put 32.7% of all
instructions into repeatedly sorting transitive observations. Callees in
the condensation graph already have immutable rows. [Rust #147619](https://github.com/rust-lang/rust/pull/147619)
and [#147630](https://github.com/rust-lang/rust/pull/147630) study unions
of chunked bitsets and avoiding unnecessary work on equal chunks. In Imre
the same observation has a stable rank within a solve, even when shared
by unrelated dependencies. Store nonempty 64-bit words per component.
Use one dense accumulator for the whole solve and clear only touched words.

[ty #24161](https://github.com/astral-sh/ruff/pull/24161) weighs interning
sets against repeated construction. [ty #21686](https://github.com/astral-sh/ruff/pull/21686)
raises a separate question about depending on hash iteration order in a
fixed point. Keep the observation dictionary local to the solve, ordered
by logical value. Externally visible equality and iteration use the actual
observations. Use direct indexing for dense SSA, return and pending cells,
and a lookup-only map for abstract places whose keys consist of compiler
IDs. No scheduling decision depends on iterating the map.

## Finite callable alternatives

[ty #30218](https://github.com/astral-sh/ruff/pull/30218) illustrates why
a keyword valid for one target says nothing about the others.
[ty #20860](https://github.com/astral-sh/ruff/pull/20860),
[#26696](https://github.com/astral-sh/ruff/pull/26696),
[#28428](https://github.com/astral-sh/ruff/pull/28428) and
[#26778](https://github.com/astral-sh/ruff/pull/26778) document changes
and rejected heuristics for distinguishing descriptors and callable
values when only annotations are available. Imre knows where the value
was installed. A function stored on an instance stays unbound. A function
in a class dictionary binds a receiver during ordinary instance access.
An implicit call on an instance looks for `__call__` on its type. A field
of that name matters for explicit access. [ty #24550](https://github.com/astral-sh/ruff/pull/24550)
explains additional metaclass paths that are outside this model.

[Julia #42766](https://github.com/JuliaLang/julia/pull/42766) preserves
a specialized implementation per union arm for later inlining. Keep the
exact semantic binding through physical selection, even if the candidate
implementations share one declaration or one layout. [Codon #892](https://github.com/exaloop/codon/pull/892)
discusses invalidation of narrowed member paths across calls. Dispatch
on the captured SSA value. Rereading mutable storage after evaluating
arguments could select a different target.

### Callable identities and signatures

[Ruff #30356](https://github.com/astral-sh/ruff/pull/30356) and
[#32186](https://github.com/astral-sh/ruff/pull/32186) preserve parameter
order with one node per declaration. Error recovery may preserve invalid
syntax too. Check the signature before trusting the positions. Use the
same declaration queue for functions and lambdas. Evaluate defaults in
the enclosing scope before entering the body scope indexed by ty.

[ty #29025](https://github.com/astral-sh/ruff/pull/29025) and
[#29553](https://github.com/astral-sh/ruff/pull/29553) explore stable
identity and finite signatures in the presence of recursive inference.
[#29623](https://github.com/astral-sh/ruff/pull/29623) shows how premature
merging across wrappers loses callable information. Separate declaration
identity, runtime identity and specialization. Never use the evolving
result type as part of the declaration identity. Repeated closures will
need their own environments and identity evidence.

[Codon's keyword ordering fix](https://github.com/exaloop/codon/commit/9e193926)
and its type checker's tuple and named tuple packing illustrate why
evaluation, binding and representation should be separate. Preserve
evaluation in SSA and bind once per selected callee. Python's keyword
pack is a fresh mutable dictionary whenever a callee observes it.

### Source identity and relative imports

[ty #21745](https://github.com/astral-sh/ruff/pull/21745) and
[#21817](https://github.com/astral-sh/ruff/pull/21817) explain fallback
searches from the importing file in underspecified workspaces.
[#30743](https://github.com/astral-sh/ruff/pull/30743) distinguishes
runtime searches from searches that might find a stub. The unmerged
[Ruff #32314](https://github.com/astral-sh/ruff/pull/32314) illustrates
the hazards of guessing sibling names around namespace packages.
Imre already has the runtime identity. Pass it to the [resolver and
dependency query](https://github.com/sharifhsn/ruff/commit/4dd93d3a70369e7ce5f5f76e99ae6376a32bd016).
Reverse typing lookup lost relative imports in e.g. `tomllib` outside
the project root. The same script executed as a file has no parent
package. The loader context must participate in the query key.

### Lexical ownership

[ty #29815](https://github.com/astral-sh/ruff/pull/29815) and
[#29813](https://github.com/astral-sh/ruff/pull/29813) give counterexamples
to copying the type or value visible when a lambda is defined. An alias
can run after another loop iteration or an intervening nonlocal write.
[ty #28423](https://github.com/astral-sh/ruff/pull/28423) considers the
costs of recording reaching definitions. The lexical owner question
can be answered on the shared semantic index before inferring types.
[ty #31561](https://github.com/astral-sh/ruff/pull/31561) illustrates
the special case of implicit class cells. They require explicit support.

[Julia #60567](https://github.com/JuliaLang/julia/pull/60567) discusses
when a captured binding can avoid indirection and the limits of a
syntactic assignment count. [#60577](https://github.com/JuliaLang/julia/pull/60577)
adds runtime checks for cases that IR tests alone missed. Codon's
`ScopingVisitor::processChildCaptures` propagates dependencies through
intervening functions. Its type checker initializes captured parameters
at entry before retrying inference. Keep one lexical owner per cell,
forward the actual reference across each intervening callable and
distinguish evaluated defaults from live references. Require a proof
before replacing a mutable cell with the value at definition time.

## Known methods and sequence bounds

[PR 17351](https://github.com/astral-sh/ruff/pull/17351) introduced
literal prefix checks for platform gates. Reviewers discussed adding
suffix tests and the limited benefit of a second specialized method.
[PR 20317](https://github.com/astral-sh/ruff/pull/20317) documents the
runtime type distinction between a built-in method and a method wrapper.
[PR 29836](https://github.com/astral-sh/ruff/pull/29836) explored a
broader relation helper. [PR 30811](https://github.com/astral-sh/ruff/pull/30811)
instead avoids pairwise relation checks after exact equality has failed.
Preserve that fast path and make the direction part of the target
identity. Both methods share one signature rule, one window operation
and one return-type refinement in the fork. Display the correct method
type and link its name to the method on str.

[PR 25446](https://github.com/astral-sh/ruff/pull/25446) explains why
unknown slice operands need to retain their types. [PR 25966](https://github.com/astral-sh/ruff/pull/25966)
covers zero steps on native sequences. [PR 26151](https://github.com/astral-sh/ruff/pull/26151)
describes the ambiguity of a variable middle in a tuple. Keep the
type-dependent checks at the caller. Share the index arithmetic for
fixed lengths and the Unicode comparison window in the fork's
`ty_python_algorithms` crate, which also holds the C3 merge kernel.
This crate has no parser or database dependency. Only valid offsets
are evaluated, even at a signed minimum step. The algorithms can
therefore be used without assuming the machine layout of Python values.

## Implicit operations and type slots

An implicit call and a user-written attribute access have different
receivers for lookup. [CPython 31863](https://github.com/python/cpython/pull/31863)
gives a small case involving `str`. The API debate in
[144990](https://github.com/python/cpython/pull/144990) distinguishes
retrieving a descriptor from binding it, and
[148432](https://github.com/python/cpython/pull/148432) explores folding
a lookup when the type is stable. The compiler must still observe a
later change of the class or a builtin alias. Reading the same symbol
on the instance would incorrectly admit an instance shadow.

ty [26711](https://github.com/astral-sh/ruff/pull/26711) and
[26713](https://github.com/astral-sh/ruff/pull/26713) explain why a
blanket callable-as-descriptor rule loses information during specialization.
[28833](https://github.com/astral-sh/ruff/pull/28833) and
[28214](https://github.com/astral-sh/ruff/pull/28214) preserve narrowed
receivers and unions of results. [27090](https://github.com/astral-sh/ruff/pull/27090)
emphasizes diagnostics for implicit calls. Use the operation's source
span throughout expansion. Bind a specific receiver at the class slot,
reuse normal argument binding and verify the return contract **after**
calling. A guard may split a receiver without implying a single return
type. This rule applies even if all observed calls use one class.

## Streaming a private collection

[Codon 862](https://github.com/exaloop/codon/pull/862) expands array
fusion to reductions. [794](https://github.com/exaloop/codon/pull/794)
and [703](https://github.com/exaloop/codon/pull/703) show how residual
helpers and coercion mistakes can defeat that approach. Keep arithmetic
in the ordinary checked semantic operations. Verify the generated code
for allocation traffic and surviving helper calls. Julia
[49228](https://github.com/JuliaLang/julia/pull/49228) discusses duplicated
work from excessive fusion, while
[31300](https://github.com/JuliaLang/julia/pull/31300) considers evaluating
an aliased destination once. Each stage must visit each input exactly
once, even when a subsequent stage has no use for a field.

[LLVM 203460](https://github.com/llvm/llvm-project/pull/203460) illustrates
the danger of moving a call across iterations, including calls that do
not write memory. [254127](https://github.com/llvm/llvm-project/pull/254127)
considers the cost of complete chains when neighboring loops in isolation
show little reuse. MLIR's [alias discussion](https://github.com/llvm/llvm-project/pull/257965)
and [non-affine counterexample](https://github.com/llvm/llvm-project/pull/258085)
motivate accounting for **every** collection use. Reject an unclassified
alias or call. Even in a private region two fallible stages can reverse
the first visible exception. Preserve stage-local order and require a
proof that all but at most one stage are total on the proposed inputs.

## Math library observability

[LLVM 228793](https://github.com/llvm/llvm-project/pull/228793) and
[237813](https://github.com/llvm/llvm-project/pull/237813) discuss the
memory and ordering obligations of combining two calls when a C caller
can inspect `errno`. [253869](https://github.com/llvm/llvm-project/pull/253869)
explains the hazards of merging conflicting declaration attributes across
LLVM modules. Emit one consistently compiled translation unit. Revisit
these flags if linking bitcode from a component that observes math
`errno`. [CPython 156968](https://github.com/python/cpython/pull/156968)
describes platform differences in how math libraries signal errors.
Imre tests inputs and results explicitly. It still observes `errno` from
system calls such as random seeding. Do not infer portable bit equality
from one libc. [LLVM 95736](https://github.com/llvm/llvm-project/pull/95736)
illustrates the precision tradeoffs in implementing just one function.
Retain the system power and log implementations, disable contraction and
fast math, and validate the local paired sine and cosine implementation
on the benchmark's complete domain and a wider deterministic sample.

## Literal bytes, keys and captured methods

[Ruff 30207](https://github.com/astral-sh/ruff/pull/30207) demonstrates
a false narrowing when two invalid UTF-8 byte keys become the same
replacement character. Use a separate typed ID for arbitrary bytes.
[Ruff 30738](https://github.com/astral-sh/ruff/pull/30738) describes
borrowing a single literal and preallocating once for adjacent literals.
Take that decoded view directly from the flat tree. The parser already
handles consecutive escapes and preserves unknown ones. Reinterpreting
the spelling would duplicate the work discussed in
[30729](https://github.com/astral-sh/ruff/pull/30729) and
[30376](https://github.com/astral-sh/ruff/pull/30376).
Keep one optional discriminated constant in the fact table. Adding a
field to every value has a measurable cost, as the size and alignment
tradeoff in [31197](https://github.com/astral-sh/ruff/pull/31197) illustrates.

[CPython 138181](https://github.com/python/cpython/pull/138181) discusses
sharing the byte quoting algorithm and preserving type-specific errors.
Use common short escapes, hexadecimal spelling and quote choice. Raw
octets never depend on the Unicode database. Iterable conversion can
fail after advancing a cursor, so check each item as consumed.
[The fork](https://github.com/sharifhsn/ruff/commit/6f31c8133086d8833a88ded314a93d0f5a252fe3)
also preserves the captured literal when displaying a bound predicate's
typeshed signature. Duplicating a handwritten string signature for
bytes would miss other readable buffers. Only an exact operand of
the required kind licenses evaluating a literal predicate in Imre.

## Optimized source locations

[Codon 895](https://github.com/exaloop/codon/pull/895) proposes keeping
debug information with optimized code. Separate requiring debug data
from changing frame layout. [LLVM 229615](https://github.com/llvm/llvm-project/pull/229615)
and [242129](https://github.com/llvm/llvm-project/pull/242129) discuss
the ambiguity of hoisted instructions, how inline stacks are rebuilt
and what a line-table downgrade can lose. [LLVM 245653](https://github.com/llvm/llvm-project/pull/245653)
describes the loss of useful profiling samples even with a formally
valid line-zero record. These are design discussions. No experimental
LLVM switches are required here. Preserve the compiler's own ranges
outside the hot representation. Join optimized PCs only to actual
reported locations, and publish the unassigned share beside every map.

## Integer joins and predicates

[MLIR 196616](https://github.com/llvm/llvm-project/pull/196616) reports
nontermination in practice when loop-carried ranges grow one step at a
time. The merge can occur outside the operation callback. The follow-up
[197050](https://github.com/llvm/llvm-project/pull/197050) discusses
whether a generic framework hook earns its cost. Keep a budget at each
semantic join, including call results and memory. For integer intervals
count changes at each end independently. A late length upper bound
must survive a long sequence of decreasing lower bounds. Jump first to
a sign threshold, then open that end if evidence crosses it. Recompute
bounded returns from every live return operand after convergence. This
last step matters for two counters moving towards one another. A single
return site can see many successively wider exit ranges.

[MyPy 9148](https://github.com/python/mypy/pull/9148) documents a wrong
ordered comparison after assuming an equality fast path applied to
ordering. [CPython 150425](https://github.com/python/cpython/pull/150425)
explores splitting full-width specializations into tiers. The discussion
of [151290](https://github.com/python/cpython/pull/151290) and the small
buffer cases in [163989](https://github.com/python/cpython/pull/163989)
illustrate why the top digits and the sign matter. Imre normalizes after
every wide operation. A word cannot equal a wide number. Ordering those
two needs the wide sign. Two distinct wide allocations can compare equal.
A shared immutable payload has identical value, and both word lanes are
zero. Test both orders and both equal and unequal payload addresses.

## Alternatives and table occupancy

[ty 31168](https://github.com/astral-sh/ruff/pull/31168) measures
the trade of an extra allocation at length two for a smaller inline
definition list. Imre already stored a single alternative inline. Its
extra word came from a fat slice pointer. Use the same
[ThinVec](https://github.com/mozilla/thin-vec/pull/33) dependency as
ty. Preserve sorted, unique alternatives on insertion and leave a
subset join untouched. The benchmark retains the complete dump check.

[LLVM 258161](https://github.com/llvm/llvm-project/pull/258161) weighs
the instruction cost of compact occupancy metadata against its footprint.
[Hashbrown 305](https://github.com/rust-lang/hashbrown/pull/305)
finds many empty lookups. [CPython 158899](https://github.com/python/cpython/pull/158899)
was closed after a microbenchmark improvement failed to transfer to
applications. Check the whole workload. For a word set, zero in a
bucket can indicate vacancy if the membership of the actual zero is
stored separately. No user key is reserved. A set containing just zero
can have a null backing allocation. Fast negative queries and clear
must both handle that state. A generic table probe checks equality
eligibility before key conversion. A huge integer cannot match a word,
a fractional float cannot match an integer, and only zero and one
can match a boolean. This also avoids turning a miss into a conversion
exception.

### Live ordered mappings

[CPython 6827](https://github.com/python/cpython/pull/6827) tests
iteration in both directions. A set comparison alone misses broken order.
The [3.14.5 cursor implementation](https://github.com/python/cpython/blob/v3.14.5/Objects/dictobject.c#L4910-L5660)
tracks an entry position independently of the initial size and distinguishes
an invalidated iterator from one already exhausted. The tests change
values in place, reinsert after clear, grow the table before the first
pull and retain a cursor beyond its creating function.
[CPython 163008](https://github.com/python/cpython/pull/163008) examines
when direct bulk access is safe. Keep the ordinary cursor around callback
boundaries where mutation remains possible.
[Julia 63809](https://github.com/JuliaLang/julia/pull/63809) discusses the
costs of maintaining order for misses and removal. In a closed program
a dictionary used only for lookup needs no secondary index. Choose once
after joining aliases. Retain a common probe and equality rule so layout
selection cannot change numeric membership.

### Stable lengths and checked access

[Julia 56673](https://github.com/JuliaLang/julia/pull/56673) separates
the correctness of a bounds check, propagation of caller assumptions
and the semantics of traversing unequal arrays. Imre never transfers
one input's length to another. [LLVM 235161](https://github.com/llvm/llvm-project/pull/235161)
explores proving inequalities across both arms of a disjunction. Joins
of differently sized lists can still establish safe access via the
shortest candidate. The same join is insufficient to erase unpack
arity checks or to compute the normalized offset of a negative index.

### Size, indirection and escape

[Julia 65638](https://github.com/JuliaLang/julia/pull/65638) shows why a
second memory lookup matters when visiting unrelated heap objects and
why lifetime assumptions about metadata must be explicit.
[LLVM 169896](https://github.com/llvm/llvm-project/pull/169896) separates
a proposed confinement analysis from one consumer. Imre similarly
keeps the placement budget separate from proof of a fixed extent. An
escaping array with three known elements can still eliminate its
backing pointer, capacity and count. Small homogeneous literals test
that distinction independently of stack promotion. Larger shapes keep
the general ABI to limit type proliferation and stack use.

### Exceptions, SSA and unwinding

[CPython 25729](https://github.com/python/cpython/pull/25729) moves
protected intervals out of the normal bytecode path. Imre has an
exceptional successor before each fallible instruction. A handler may
read locals that were last written at different points of the same
basic block. Record overwritten bindings only after a protected edge
exists and resolve the demanded block parameters from that history.
The verifier checks dominance at the throw point. See the related
[CPython discussion of lasti](https://github.com/python/cpython/pull/100467).

Retain the semantic edges until physical lowering. A resolved local
raise can branch directly with its typed payload. For a fallible call
with a live local handler use Clang's native exception lowering. This
choice is specific to our current Linux target. See the invoke and
landing-pad logic in [Codon's LLVM visitor](https://github.com/exaloop/codon/blob/develop/codon/cir/llvm/llvisitor.cpp),
the platform issues in [Codon 823](https://github.com/exaloop/codon/pull/823)
and the verifier discussion in [LLVM 87198](https://github.com/llvm/llvm-project/pull/87198).
We emit a single family of typed functions. A translation unit with
native catches uses the C++ frontend to generate the LLVM exception
tables. C-only units retain the lighter toolchain and linkage. Keep
the same floating-point flags and allocation semantics.

A jump buffer around a whole suite risks losing writes to local storage
on the exceptional return. [Julia 65827](https://github.com/JuliaLang/julia/pull/65827)
identifies the C language rule. [Julia 65963](https://github.com/JuliaLang/julia/pull/65963)
shows how even a singleton discriminant can go stale.
[Julia 66324](https://github.com/JuliaLang/julia/pull/66324) illustrates
the separate danger for previously written mutable aliases.
Returning a status through every callee would instead require a branch
at every nested helper and an ABI for the extra result. Typed error
results have target-specific constraints as [Swift 92169](https://github.com/swiftlang/swift/pull/92169)
illustrates. Measure the cost of the chosen native tables as the number
of protected sites grows.

An explicit return, break or continue can override a pending exception.
[MyPy 19353](https://github.com/python/mypy/pull/19353) describes
lost exceptions in a suspended finally suite. Imre joins only exits
that require the same continuation. A cleanup executes outside its own
region and forwards the original exit only if cleanup completed normally.
Normal completion enters the else suite outside the sibling handlers.
The current design may duplicate a finally body for dissimilar exits.
Generators require additional saved state before this can span suspension.

[CPython 163384](https://github.com/python/cpython/pull/163384)
describes how a finally clause entered on failure sees the pending
exception. Test this explicitly against CPython 3.14 including a helper
function called by the cleanup. A normal entry has no such new binding.
[CPython 111676](https://github.com/python/cpython/pull/111676)
illustrates why restoring the previous context matters after generator
resumption. [CPython 152151](https://github.com/python/cpython/pull/152151)
discusses multiple failures during exit callbacks. The current ambient
input solves synchronous observation and re-raising. Chaining, suppression
and suspended handler stacks require their own semantic state.

## Exact class identity and class tests

[ty 32006](https://github.com/astral-sh/ruff/pull/32006) relates an
impossible narrowing to the truth of the condition itself.
[ty 30393](https://github.com/astral-sh/ruff/pull/30393) discusses
class equality with a hypothetical metaclass override. A compiler must
justify the excluded path by runtime semantics. For exact class tests
use identity. [ty 29405](https://github.com/astral-sh/ruff/pull/29405)
distinguishes a runtime generic alias from a class, which matters to
`isinstance`. [mypyc 19957](https://github.com/python/mypy/pull/19957)
describes a closed-subclass optimization invalidated by interpreted
subclasses. Only apply the static relation to supported hierarchies.
[Codon 892](https://github.com/exaloop/codon/pull/892) motivates
preserving flow facts beyond a single syntactic pattern. Explicit
operands and dependency subscriptions let the same predicate apply
after aliasing a builtin or introducing a new join.

[CPython 27938](https://github.com/python/cpython/pull/27938) discusses
range iterator state near integer limits. Compare
[range_iter](https://github.com/python/cpython/blob/v3.14.5/Objects/rangeobject.c)
and [unicode_iter](https://github.com/python/cpython/blob/v3.14.5/Objects/unicodeobject.c)
against the target interpreter. A short range can still need a long
cursor because of the potential one-past update. The visible class of
a Unicode iterator distinguishes compact ASCII. Test the program both
before and after advancing the same iterator.

## Lexical paths are shared, rendering depends on the consumer

[ty 27814](https://github.com/astral-sh/ruff/pull/27814) and the wider
[27830 proposal](https://github.com/astral-sh/ruff/pull/27830) discuss
how much context a diagnostic needs to distinguish two bindings.
[Inlay hints](https://github.com/astral-sh/ruff/pull/29820) must in turn
match what an edit inserts. Neither policy gives Python's runtime
qualified name. The fork shares a borrowed iterator over named scopes
between the diagnostic renderer and the compiler. It leaves diagnostic
qualification decisions to ty.

[CPython 10307](https://github.com/python/cpython/pull/10307) shows
the ambiguities of finding nested classes by text. The [PEP 695
implementation](https://github.com/python/cpython/pull/103764)
introduced type parameter scopes. Use the real lexical parents, skipping
those scopes. Follow [CPython 3.14.5's compiler_set_qualname](https://github.com/python/cpython/blob/v3.14.5/Python/compile.c)
for local function separators and explicit global declarations. Keep the
path separate from the module and the definition's identity. Even two
objects with the same qualified name need not be interchangeable.

## Class body bindings

[ty 25224](https://github.com/astral-sh/ruff/pull/25224) shows why
`class A: A = A` can raise before `A` exists in the module.
[ty 27786](https://github.com/astral-sh/ruff/pull/27786) describes a
global retaining its old value through a conditional write.
[ty 27325](https://github.com/astral-sh/ruff/pull/27325) distinguishes
rebinding an import from changing a declared type. The compiler needs
the scope that receives the write and a separate account of whether it
has happened. A syntactic binding cannot answer both. In a class, even
a same-named outer function local is skipped after a missing class-local
read. A genuine free variable without a class-local binding follows a
different lookup rule.

[The packed-name experiment](https://github.com/astral-sh/ruff/pull/30821)
also documents costs at wildcard re-exports and cached inference
boundaries. Reuse a borrowed name in the index. Intern once across the
compiler graph when a name must outlive the parsed file. The shared
binding query allocates no new name pool.

### Source joins and identity

[Wasmtime 13711](https://github.com/bytecodealliance/wasmtime/pull/13711)
used the SSA builder to remove redundant block arguments. Review raised
the cost of construction and the hazard of special block categories.
Sightglass results were neutral. In Imre a copy still matters if an edge
projects the type or interval. [LLVM 151132](https://github.com/llvm/llvm-project/pull/151132)
illustrates the difficulty of recovering predicate information across
joins and the cost of additional analysis. Keep the projections at
construction. Track successful value identity separately from facts
known on a particular path. The source graph also admits critical
edges. The stronger invariant behind
[Swift 90776](https://github.com/swiftlang/swift/pull/90776) cannot be
assumed here. Preserve both argument lists of a conditional jump.

An initial bounded sweep through block parameters depended on block
order. A second attempt eagerly propagated disagreements to users and
left 622,421 values on the Black graph. The current implementation uses
one iterative Tarjan traversal shared with control-flow regions and
the interprocedural effect graph. It gives groups in dependency order
without allocating reverse adjacency lists. A component with disagreeing
external inputs stays opaque, even if partial forwarding inside it could
eliminate additional rows. This leaves 587,457 values. Bounded sweeps
left 574,862 but missed some mutually recursive copies and changed Go
machine code. The component rule has no iteration cutoff and supports
the same identity query on verified revisions.

## Relational checks and successful operations

[LLVM 251344](https://github.com/llvm/llvm-project/pull/251344)
illustrates a remaining-length test that a plain interval loses across
a latch. The review and downstream reports around
[LLVM 155253](https://github.com/llvm/llvm-project/pull/155253) highlight
how sensitive a deduction from successful access is to the actual size
of an object. [Rust 86383](https://github.com/rust-lang/rust/pull/86383)
made slice length visible in MIR and dropped an unrelated heuristic for
borrow elimination. Keep length and iterator semantics available during
analysis. Avoid deductions from generated pointer arithmetic.

[Numba 4432](https://github.com/numba/numba/pull/4432) discusses the
need for exception context and parallel reporting when adding bounds
checks. Python list operations in Imre always start checked. A normal
continuation can refine a successful key, including a negative one.
A handler or a path bypassing the access cannot use that witness. A
symbolic proof that would cross an explicit wrapping operation needs an
independent no-overflow proof. This excludes some safe programs and lets
the ordinary checked implementation handle them.

## When a store can use a select

[LLVM 197983](https://github.com/llvm/llvm-project/pull/197983)
describes how a size heuristic can exclude a same-address store before
the proof runs. [LLVM 143766](https://github.com/llvm/llvm-project/pull/143766)
proposes handling phi nodes when flattening a branch. Imre keeps the
join arguments and path refinements as explicit proof obligations.
Only already readable locations with an identical incoming value on
the bypass are eligible for a write on both paths.

[LLVM 244382](https://github.com/llvm/llvm-project/pull/244382) and
[LLVM 245173](https://github.com/llvm/llvm-project/pull/245173)
discuss target-specific losses from moving between selects and branches.
Predictability and critical path length matter. Keep the eligible arm
small, emit a value choice, allow target selection to decide the machine
instruction, and check actual timings on the workload. Dynamic instruction
count increased on Fannkuch while its elapsed time fell.

## Callable execution, transport and suspension state

* Ruff [#32014](https://github.com/astral-sh/ruff/pull/32014)
  caches execution kind with the callable, keeping syntax lookups off
  repeated uses. [#31766](https://github.com/astral-sh/ruff/pull/31766)
  collects yields separately from checking reachability. Compare
  [#30812](https://github.com/astral-sh/ruff/pull/30812) on recursive
  return inference. Keep the syntactic classification even if all
  yields disappear. Our fork exposes it from the indexed scope, reuses
  it at definition inference and still caches it on signatures.
  [#27598](https://github.com/astral-sh/ruff/pull/27598) explains why
  extracting protocol constraints from annotations needs care with
  variance. Imre propagates actual sends towards producers and yielded
  values towards consumers. An annotation alone cannot pin either ABI.
* Mypy [#1137](https://github.com/python/mypy/pull/1137) models yields
  as expressions. [#12048](https://github.com/python/mypy/pull/12048)
  distinguishes illegal comprehension placement from a legal nested
  scope. A lambda must own its body yields while its defaults execute
  outside that scope. The fork's lambda inference therefore checks a
  contextual generator signature independently of a containing function.
* Codon's [#724](https://github.com/exaloop/codon/pull/724) discusses
  the hazard of probing a completed coroutine. Its
  `stdlib/internal/types/generator.codon` checks completion around
  resumption. Imre keeps that distinction inside the cursor. Exhaustion
  is idempotent, and attempts to reenter a running body fail before
  touching saved fields. CPython's
  [gen_send_ex2 and gen_close](https://github.com/python/cpython/blob/v3.14.5/Objects/genobject.c)
  also distinguish fresh, suspended, executing and finished generators.
  [#107563](https://github.com/python/cpython/pull/107563) motivates
  clearing suspended exception roots. [#154492](https://github.com/python/cpython/pull/154492)
  illustrates a version-sensitive edge of PEP 479 for fresh generators.
* Rust [#120168](https://github.com/rust-lang/rust/pull/120168)
  and [#135527](https://github.com/rust-lang/rust/pull/135527)
  explore sharing coroutine inputs with later locals. Imre overlaps
  whole mutually exclusive states. Within a state each live SSA value
  gets its own field. A saved cell remains a pointer to the same cell.
  The compiler never keeps an interior reference to a reused frame slot.
* LLVM [#88806](https://github.com/llvm/llvm-project/pull/88806)
  and [#127653](https://github.com/llvm/llvm-project/pull/127653)
  show how missing lifetime markers and copies of arguments complicate
  recovering frame membership after lowering. [#133918](https://github.com/llvm/llvm-project/pull/133918)
  shows why an apparently dead store may be visible across suspension.
  Imre computes liveness on the semantic CFG with explicit normal,
  throw and close successors and emits ordinary typed transfers.
  LLVM can still eliminate unused loads or stores after inlining.

## Driving a delegated iterator

[PEP 380](https://peps.python.org/pep-0380/) specifies a loop over
`iter(expr)`. In Ruff [#27987](https://github.com/astral-sh/ruff/pull/27987)
the distinction between the iterable and its iterator changes both send
constraints and the type of the result. This is why Imre attaches
forwarding to a cursor. A non-None send to zip cannot be forwarded
to a generator inside the zip.

CPython [#94097](https://github.com/python/cpython/pull/94097) exercises
throw and close across multiple suspended frames. Compare
[#96010](https://github.com/python/cpython/pull/96010), which moved
special handling into control flow, and
[#19858](https://github.com/python/cpython/pull/19858) and
[#19896](https://github.com/python/cpython/pull/19896) on exception
chaining and traceback frames. Synthesizing a normal for loop would
lose delegated returns and the first chance to handle an injected
exception. Imre gives those operations their own SSA edges. Capturing
full Python tracebacks and causal chains remains separate work.

Mypyc [#9660](https://github.com/python/mypy/pull/9660) exposes the
complexity of out-parameters for delegated exceptions. The send
protocol in [#21979](https://github.com/python/mypy/pull/21979)
distinguishes the next item, normal completion and failure. Imre uses
a typed union selected by the readiness edge, plus native unwinding
for failure. A raw return and the result of an already exhausted cursor
remain distinct. The user-facing iterator API may materialize an
exception, while delegation never round-trips the payload through
exception text.

## Observing a variable-length sequence

CPython [#125202](https://github.com/python/cpython/pull/125202)
uses a writer for list repr. [#132801](https://github.com/python/cpython/pull/132801)
and [#132811](https://github.com/python/cpython/pull/132811) discuss
retaining the current element because repr can mutate the source.
The [3.14 implementation](https://github.com/python/cpython/blob/v3.14.5/Objects/listobject.c)
also reads length on every iteration. Imre copies one typed element
and uses its native presentation before moving to the next. The writer
owns a growing unpublished byte buffer. A constant length is used only
for an independently proven inline list. Only statically finite
layouts with supported element presentations are accepted. Recursive
container payloads would also need an identity-based recursion guard.

## Native reuse and matching inputs

The direct mode in [sccache #1882](https://github.com/mozilla/sccache/pull/1882)
saves a preprocessor invocation. An include list alone cannot detect
a new file earlier in the search order. Imre reruns preprocessing and
includes the resulting bytes in the key. Compare [ccache #815](https://github.com/ccache/ccache/pull/815)
on line directives, and [ccache #1769](https://github.com/ccache/ccache/pull/1769)
on paths that remain observable through debug symbols or macros.
[sccache #2868](https://github.com/mozilla/sccache/pull/2868) addresses
incorrect reuse across different worktrees. Imre keeps the working
directory, effective frontend options and any mapped source digest.

In a six-program Clang 18 experiment, compiling the preprocessor output
as a separate translation changed executable bytes in all six builds.
Compiling the original unit and linking separately matched the six
ordinary builds. Debug producer strings included unique staging paths.
The driver now keeps Clang's version, drops recording that command
string and checks mapped output independently. Reusing a whole
executable would also require tracking the linker, its scripts, search
directories, startup objects and libraries. Relink every build instead.

## Higher-order traversal

[CPython 3.14.5](https://github.com/python/cpython/blob/v3.14.5/Python/bltinmodule.c#L1320-L1676)
collects a row in argument order and calls the target directly. Compare
[vectorcall](https://github.com/python/cpython/pull/24955) and the
[strict map lifetime correction](https://github.com/python/cpython/pull/140543).
A callback failure and an exhausted input have different consequences.
Function arguments must remain alive during later pulls, including a
strict probe that can itself execute user code.

[Codon's generator formulation](https://github.com/exaloop/codon/blob/e0cf82cc62ac48e70a458a2d4c6886410482be51/stdlib/internal/builtin.codon#L240-L270)
is concise but unhandled exceptions close Python generators and escaping
StopIteration becomes RuntimeError. A CPython map can continue on the
next row. [mypyc's loop specialization](https://github.com/python/mypy/pull/19649)
shows how to call the target without materializing a Python argument
tuple. Keep that benefit for shared cursors and explicit next calls too.
Expose the callback as a separate ordinary call to the solver. Keeping
a second argument binder in the cursor backend would make defaults,
bound receivers and specialization diverge.

A first pass introduced a whole-program solve after each family of
implicit operations. A joint walk with protocols preserved facts but did
not help a graph with only map expansions. Staging the edits let a split
use the same original revision on incomplete graphs. Commit the edits,
drop the old analysis and solve again. Newly copied functions see the
original bodies and resolve their own implicit calls in the next round.
Numeric folds still need stable facts after all implicit calls.

## Which invocation owns a recursive result

[Codon's allocation pass](https://github.com/exaloop/codon/pull/39)
removes redundant objects and promotes small, nonescaping requests to
fixed stack slots. The [loop hoisting review](https://github.com/exaloop/codon/pull/534)
includes a crashing example. The [current implementation](https://github.com/exaloop/codon/blob/e0cf82cc62ac48e70a458a2d4c6886410482be51/codon/cir/llvm/optimize.cpp)
checks loop-carried values, release edges and alignment. Hoisting a
single cell cannot represent two live children made by the same call
site. The LLVM [conservative GC discussion](https://github.com/llvm/llvm-project/pull/113299)
also distinguishes whether the collector frees a pointer from whether
a callee can retain it. Imre has the builder's entire component and
all incoming edges before lowering. Prove the lifetime there.

OxCaml's [Reaper escape analysis](https://github.com/oxcaml/oxcaml/pull/8307)
uses existing points-to edges, conservatively handling stores, tail
calls and exceptions. A returned node can still have a bounded lifetime
if the owner is one frame further out. Carry the argument through
every recursive edge. Compare the [early end of an exclave](https://github.com/ocaml-flambda/ocaml-jst/pull/51).
Imre has no need for an early end here. The caller stays alive while
the builder and subsequent readers execute.

Three failures shaped the lifetime rule.

* [Lost end through renaming](https://github.com/oxcaml/oxcaml/pull/8295).
  A renamed continuation can lose the use that kept cleanup alive.
  Delay placement until after semantic rewrites, verify the entire
  certificate and attach cleanup to the owning activation.
* [Unwinding with stale allocator state](https://github.com/oxcaml/oxcaml/pull/7945).
  Use a local head pointer and language-level unwind cleanup. Imre
  does not implement asynchronous language exceptions.
* [Per-iteration retention](https://github.com/oxcaml/oxcaml/pull/8862).
  A correct lifetime can still hoard memory. Reject an outside call
  in any live control-flow cycle, including an exception edge.

[Zig's pool preheating](https://github.com/ziglang/zig/pull/25429)
and [small arenas](https://github.com/ziglang/zig/pull/25236) motivate
measuring allocation calls independently of elapsed time. A fixed
first block limits the stack cost and avoids the allocator on short
chains. Keep every earlier slab intact during growth. The
[bumpalo rewind fix](https://github.com/fitzgen/bumpalo/pull/315)
illustrates the danger of restoring a cursor across chunks. Release
the whole area once on return or unwind. No partial reset is required.

## Reusing outputs across separate calls

The [saved optimizer](https://github.com/sharifhsn/imre/blob/pre-rewrite-2027-01-01/crates/imre-compiler/src/llvm/projections.rs)
recognizes moves of a tuple projection and remembers one previous pair
of immediate integers. Its history includes repairs for scoped moves
(`dea36e3a6`), duplicated bodies (`e832810f2`) and optional payloads
(`b3a0b8909`). The observed benefit at tree depth 15 survived despite
the old implementation retaining and releasing heap records. Recover
the dependency proof over SSA parameters, block arguments and Python
argument binding. No recognition of the source spelling is necessary.

The [Julia effects experiment](https://github.com/JuliaLang/julia/pull/61394)
was [reverted for correctness](https://github.com/JuliaLang/julia/pull/62697).
The [revised design discussion](https://github.com/JuliaLang/julia/pull/63464)
describes a livelock when an acquire load inside an effect-free call
was considered a stable read. [Mutable results](https://github.com/JuliaLang/julia/pull/64574)
and [incomparable conditional effects](https://github.com/JuliaLang/julia/pull/65329)
are further reasons to keep independent obligations. A function can
write nothing while reading mutable memory. It can initialize private
objects while returning a deterministic integer. It can also reliably
diverge or raise for one input.

Keep the first call, its exception edge and its exact argument evaluation
order. Only a normal return can populate the entry. A successful previous
call supplies no evidence for different inputs or a changed environment.
Restrict the boundary to private state and immediate scalars. Give LLVM
no unconditional promise of termination, freedom from exceptions or
absence of memory effects. If signal handlers, adjustable recursion limits
or tracing become observable, include those dependencies or disable
reuse before supporting those features.

## Binding a function is a separate operation

* [ty #26778](https://github.com/astral-sh/ruff/pull/26778) preserves
  the original signature through generic attributes and revisits the
  distinction between instance storage and a class declaration.
  [#27030](https://github.com/astral-sh/ruff/pull/27030) is a concrete
  example of double-counting the receiver of `__new__`. A constructor
  can supply another argument after descriptor binding.
  [#28207](https://github.com/astral-sh/ruff/pull/28207) discusses the
  extra owner information required by cached generic class methods.
  These cases argue for separating how the descriptor binds from how
  its signature is specialized.
* The owner of an inherited class method is the class through which it
  was accessed. [CPython's function implementation](https://github.com/python/cpython/blob/v3.14.5/Objects/funcobject.c)
  uses the supplied owner, recovering it from the instance only when
  absent. [#29634](https://github.com/python/cpython/pull/29634)
  documents that raw static methods are also callable. The
  [chained classmethod experiment](https://github.com/python/cpython/pull/27115)
  and [its removal](https://github.com/python/cpython/pull/110163)
  rule out recursively invoking arbitrary descriptors inside the
  modern wrapper. Represent an unsupported wrapper explicitly as a
  compilation issue.
* [ty #31780](https://github.com/astral-sh/ruff/pull/31780) needs the
  selected `__get__` overload even for deprecation diagnostics.
  [mypyc #22155](https://github.com/python/mypy/pull/22155) shows how
  inferring a property accessor signature can lead to a wrong native
  call when class access returns the property itself. Keep the value
  stored in a namespace separate from its class and instance access
  results. [Codon's attribute lowering](https://github.com/exaloop/codon/blob/develop/codon/parser/visitors/typecheck/access.cpp)
  also has a direct property-call path. Imre must first prove the
  receiver and the effective class slot.
* A single callee union can accept different argument names
  ([ty #30218](https://github.com/astral-sh/ruff/pull/30218)).
  Derive a binding per alternative. Preserve the identity of each
  definition across result refinement, a related termination concern
  in [ty #29553](https://github.com/astral-sh/ruff/pull/29553).
  A rejected signature does not activate the body or contribute a
  fictitious normal result. Defer a static diagnostic until the
  alternative set is closed. For runtime errors follow the precedence
  and reporting of [CPython 3.14 argument binding](https://github.com/python/cpython/blob/v3.14.5/Python/ceval.c)
  and its [bounded spelling suggestions](https://github.com/python/cpython/blob/v3.14.5/Python/suggestions.c).
  Keyword conflicts precede excess positional arguments. Positional
  omissions precede keyword-only omissions. The receiver counts as an
  argument even if its complete physical representation is erased.

## Data descriptors, publication and lexical reachability

The [discussion of ty's protocol members](https://github.com/astral-sh/ruff/pull/25332)
revives [an earlier approach](https://github.com/astral-sh/ruff/pull/19936)
with four independent capabilities. A class read, class write,
instance read and instance write have different types and can be
missing independently. Imre must also model deletion. In particular a
missing setter still blocks writing the instance namespace.
[ty #27832](https://github.com/astral-sh/ruff/pull/27832) closed in
favor of [#27833](https://github.com/astral-sh/ruff/pull/27833),
which retains the specialized descriptor class when the standard
implementation is inherited. Rewriting every subclass to the builtin
would lose observable behavior.

[Codon #499](https://github.com/exaloop/codon/pull/499) and
[#501](https://github.com/exaloop/codon/pull/501) lower a decorated
setter to a separate method name and recognize a direct getter call.
The direct call is valuable once lookup has succeeded. Deriving the
target from the syntax of a definition misses a descriptor copied,
renamed, imported or edited before publication. In
[CPython 3.14.5](https://github.com/python/cpython/blob/v3.14.5/Objects/descrobject.c),
`property_copy` snapshots an explicit name and preserves missing
replacement accessors. `__set_name__` can then change the name through
all aliases. An earlier edit must retain its own snapshot. Even
[CPython's specialized getter](https://github.com/python/cpython/pull/163961)
needs normal call accounting. Imre exposes the call to the same binding,
effect and exception machinery as a written call. CPython's exact
recursion limit remains a separate compatibility issue.

The nested-write investigation involved four ty changes.

* [#24279](https://github.com/astral-sh/ruff/pull/24279) follows
  declarations through forwarding scopes.
* [#25387](https://github.com/astral-sh/ruff/pull/25387) includes
  possible nested writes whether or not the writer is called. The
  discussion covers both eager class execution and the cost of
  reachability. An unconditional binding inferred from this information
  would be unsound for compilation.
* [#31143](https://github.com/astral-sh/ruff/pull/31143) and
  [#31205](https://github.com/astral-sh/ruff/pull/31205) explain why
  a nested write can affect a read in a class body without contributing
  a class member, and when use-def maps can safely be finalized.

Accordingly ty summarizes lexical targets at the writing scopes. Imre
uses these as exclusions for builtin folding, then uses verified SSA
dominance and possible deletions to refine each lookup. The two proofs
run in opposite directions. A conditional nested store precludes a
permanent builtin. A successful dominating store with no deletion
precludes falling back to that builtin. Neither proves which value a
callback will leave in the slot.

## What crosses a function boundary

A function returning exactly one input has a useful contract even when the
operation cannot be removed. Julia's [initial alias forwarding](https://github.com/JuliaLang/julia/pull/61158)
and the corrections in [#63680](https://github.com/JuliaLang/julia/pull/63680)
and [#64101](https://github.com/JuliaLang/julia/pull/64101) distinguish a
relation to a particular value from a type bound. Propagating an alias to
mutable storage through an intervening write can be wrong. Imre only
projects an already evaluated argument on normal return. It never replays
an expression or a field load. LLVM's [Attributor correction](https://github.com/llvm/llvm-project/pull/231616)
is another reason to keep termination, escape, exceptions and memory
effects independent.

ty's [call-wide union constraints](https://github.com/astral-sh/ruff/pull/29236)
and [recursive constructor specialization fix](https://github.com/astral-sh/ruff/pull/30510)
address source typing and convergence. The exact SSA identity relation
is independent of any annotation and applies even when the inferred
formal admits arbitrarily many functions. Increasing the specialization
budget in response to every new getter still loses that relation once the
budget fills. The proof here is structural, finite, and computed once per
activated frame.

### Exhaustion as data

ty [#27987](https://github.com/astral-sh/ruff/pull/27987) derives
delegation channels from the cursor. CPython's unmerged
[#165179](https://github.com/python/cpython/pull/165179) illustrates
why unpacking a tuple return would corrupt a monitoring event. Imre
preserves the whole value separately from the printable message.
CPython [#162870](https://github.com/python/cpython/pull/162870) and
[#162918](https://github.com/python/cpython/pull/162918) discuss
exception chaining on generator return. The tested oracle here is
CPython 3.14.5. Neither proposed change is a specification. The native
payload retains value identity across rethrows but does not implement
exception chaining or monitoring.

## Function storage and runtime documentation

CPython [#106411](https://github.com/python/cpython/pull/106411)
discusses removing indentation from source literals at compilation,
preserving code samples and restricting the strip to spaces. The
implementation in [3.14.5](https://github.com/python/cpython/blob/v3.14.5/Python/compile.c#L1511)
retains blank lines. Replacing it with a renderer or applying a second
dedent would produce different values. [#126101](https://github.com/python/cpython/pull/126101)
also explains why looking at an arbitrary first constant is insufficient.
Use the declaration's initial literal before lowering, including implicit
concatenation, and track its presence separately from its contents.

On the Ruff fork, [#26679](https://github.com/astral-sh/ruff/pull/26679)
provided a reusable tab expansion routine with a no-tab fast path.
The new `ty_python_core::definition::runtime_docstring` works directly
on an arena suite. It keeps the raw source API available to language
services. The semantic pre-index still encodes ordinals, including
external file handles. One serializer handles all such encodings.
The existing wire format and stale input checks are unchanged.

For function attributes, [#29386](https://github.com/astral-sh/ruff/pull/29386)
discusses why an arbitrary callable need not permit assignment.
[#29461](https://github.com/astral-sh/ruff/pull/29461) shows that
writing through a custom attribute hook need not predict a later read.
[#29233](https://github.com/astral-sh/ruff/pull/29233) discusses a
different mistake, deriving presence from an annotation. Imre requires
an exact native function kind and a known key, and tracks actual
initialization. Bound methods can forward reads to the original
function after their own descriptors have taken precedence, as in
[method_getattro](https://github.com/python/cpython/blob/v3.14.5/Objects/classobject.c#L140).
They cannot forward writes.

## Integrating a helper at a widened boundary

Codon [#794](https://github.com/exaloop/codon/pull/794) attributes a
fusion slowdown to calls left in a generated loop. It forces those
calls inline and separately shortens the lifetime of a temporary array.
In Imre we can see a different failure before code generation. A helper
that stores a field on its argument loses the target once a large number
of independent functions reach that same parameter. Copying the entire
helper into a different compiled version for every argument exhausts the
version budget. Increasing the width of the abstract domain costs space
elsewhere and still leaves a cliff.

Julia [#64765](https://github.com/JuliaLang/julia/pull/64765) found a
costing error for splatted calls with unknown arity. The discussion on
[#58662](https://github.com/JuliaLang/julia/pull/58662) and the threshold
cases in [#65330](https://github.com/JuliaLang/julia/pull/65330) also
illustrate why one should separate eligibility from price. Imre requires
a direct lexical target, a complete mapping to already evaluated values,
an acyclic callee with a small single block and a finite actual for at
least one widened formal. It excludes default and closure state, packs,
generators, and operations that create further calls in the source. A
field operation can itself resolve to a property on the next solve.

The existing growth budget pays for each copied operation, a callable
test, the original call on the other arm, continuation parameters and all
edges, including copies to an exception handler. Tests compare the bill
against the verified body sizes. A previously unseen writer to a global
can make the residual arm live later. Installing call versions at the
same time would point routes at operations that became block parameters.
We re-solve the actual edited graph before picking versions and leave
already routed calls alone. No condition depends on the helper's name or
its use as a decorator.

## Observable attribute access

A type checker and a compiler ask different questions about the same
lookup. Ruff [#32339](https://github.com/astral-sh/ruff/pull/32339)
uses ordinary lookup for a literal name. [#29233](https://github.com/astral-sh/ruff/pull/29233)
points out that an annotation is insufficient evidence of initialization.
The review of [mypy #13544](https://github.com/python/mypy/pull/13544)
discusses how treating an uncertain type as absent can incorrectly
eliminate branches. An inferred type can guide the search. Runtime field
presence, deletion and exceptions must still decide the result.

CPython's [optional lookup](https://github.com/python/cpython/blob/v3.14.5/Objects/object.c#L1324)
has separate paths for generic storage, classes, modules and custom lookup.
[#158148](https://github.com/python/cpython/pull/158148) illustrates the
cost of manufacturing an AttributeError when a fast absence test suffices.
Imre first represents the full semantics. After normal argument evaluation,
only the lookup is protected. A getter may raise AttributeError itself or
observe an enclosing handled exception. A different error must propagate
with the original caller's locals. A safe fast miss needs a proof that
no descriptor or hook can run. It cannot follow just from the lack of a
field in a record.

The copy graph records successful SSA forwarding, including exact tuple
unpacking. A separate bounded walk can ask for all producers when its
single-origin query encounters a join. This walk includes currently dead
predecessors. A later solve can discover a different global binding, so
a singleton observed in the initial solve is insufficient. Exact str
literals allow a finite switch without invoking arbitrary equality. Dynamic
names, custom attribute hooks and open call boundaries remain limitations.

### Wildcard imports, runtime binding and incremental export sets

CPython 3.14.5 [import_all_from](https://github.com/python/cpython/blob/v3.14.5/Python/intrinsics.c#L40-L129)
reads `__all__`, falling back to the keys of the namespace and excluding
leading underscores only in the latter case. Lookups and writes alternate.
A failed lookup leaves preceding writes visible to a handler. A sorted set
of public type names loses both this order and the explicit private names.

Ruff [#28972](https://github.com/astral-sh/ruff/pull/28972),
[#31779](https://github.com/astral-sh/ruff/pull/31779) and
[#32039](https://github.com/astral-sh/ruff/pull/32039) illustrate the cost
of enumerating transitive exports and resolving hooks just to find a small
literal export list. The review of [#17947](https://github.com/astral-sh/ruff/pull/17947)
also raises cycles when resolving arbitrary expressions in export lists.
[#26388](https://github.com/astral-sh/ruff/pull/26388) concerns shadowing by
wildcards, while [#27119](https://github.com/astral-sh/ruff/pull/27119)
distinguishes runtime re-exports from API conventions. The discussion of
[#22314](https://github.com/astral-sh/ruff/pull/22314) shows why treating
module hooks as a substitute for import resolution is problematic.

The [fork](https://github.com/sharifhsn/ruff/commit/863f51125255be0011f5737537bc78576bf367f6)
shares the flat literal scan. ty keeps its sorted set and cycle convergence.
An independent Salsa result supplies source order and repetitions only for
modules which are targets of wildcard imports. A changed order can now
invalidate the compiler result without changing the set used by ty.

Imre validates that candidate against the actual allocation, deletion,
mutation and call graph facts after convergence. In particular an alias
can replace an item without resizing a list. Implicit consumers subscribe
to the first publication of each public name and to the values themselves.
Reading the keys once would miss later discoveries in cycles. Each import
performs guarded typed copies at the program point. There is no global map
of boxed module values. Implicit order is unobservable in this subset with
no module hooks, live namespace iteration or finalizers. Supporting those
features will require preserving insertion order where observable.

### Native providers and Python syntax

CPython [asdl_c.py](https://github.com/python/cpython/blob/v3.14.5/Parser/asdl_c.py)
generates both type declarations and initialization logic. Class
metadata, parsed fields and constructor defaults have different rules.
See [#121162](https://github.com/python/cpython/pull/121162) on replacement
and extra attributes, [#140243](https://github.com/python/cpython/pull/140243)
on omitted fields and [#137601](https://github.com/python/cpython/pull/137601)
on future constructor errors. [#159567](https://github.com/python/cpython/pull/159567)
also illustrates why assuming a universal `_field_types` based on stubs
breaks compatibility with 3.14 abstract classes.

Generate the contract from the target's `_ast` exports. Its nominal
classes report `ast` as their defining module. Give them explicit native
provenance and ordinary IR class identities and imports. Leave legacy
factories and visitors in Python. A native base requires a native
construction contract, even if a Python subclass declares no fields.
The dependency-free schema is shared with the arena. Importing these
declarations alone requires no parser in the executable.

### Demand-driven source discovery

The ty [implicit submodule discussion](https://github.com/astral-sh/ruff/pull/23273)
distinguishes a potential child from an already bound attribute. The
[deferred reference review](https://github.com/astral-sh/ruff/pull/27661)
notes that externally mutable module globals invalidate lexical snapshots.
In the shared Salsa query, record which absolute targets occur exclusively
under functions. Class bodies and imports in conditional initializer code
remain eager. Resolve real children and ancestors but defer loading those
files. A reachable import requests a batch of names. Rebuild from the same
snapshot before committing any fact that could depend on imports, writes
or aliases. Local SSA and symbol IDs never cross the revision boundary.
This is a finite growing set on a fixed graph. It can still repeat work
on long chains. Use `IMRE_EAGER_SOURCES=1` for the full-graph control.

### Native parse boundary

CPython [#13992](https://github.com/python/cpython/pull/13992) distinguishes
the public version tuple from the integer minor at the native boundary.
[#128802](https://github.com/python/cpython/pull/128802) and its eventual
[CFG alternative](https://github.com/python/cpython/pull/130769) show why
optimizing a returned tree is observable. The boundary refuses optimized
ASTs until that separate contract is implemented. Ruff
[#16106](https://github.com/astral-sh/ruff/pull/16106) separates parsing
from compiler semantic errors. A successful AST parse does not authorize
execution. A successful native projection requires a common field layout
or a checked receiver. Preserve the target version, source-byte columns
and native exception boundary independently.

### Ordered sequences

[Codon #865](https://github.com/exaloop/codon/pull/865) groups generator
and enumeration improvements with SIMD and C++ sorting. SIMD can help
scalar arrays. Neither an unstable library sort nor reversing a sorted
array preserves the identity order of distinct equal sublists. The
[CPython powersort discussion](https://github.com/python/cpython/pull/28108)
concerns scheduling runs. For short lists start with stable insertion
and merge longer runs with ties going left in both directions. Only
specialize comparisons with a total, side-effect-free native order.
Track nested reads through tuples and lists, preserve shallow aliases,
and reject arbitrary keys, NaN-capable floats and user-defined comparison
hooks until their call, exception and mutation semantics can be honored.

### Known size and escaping storage

[Codon's list](https://github.com/exaloop/codon/blob/e0cf82cc62ac48e70a458a2d4c6886410482be51/stdlib/internal/types/collections/list.codon#L330)
copies two spans at a known size. Its growth routine needs the base
of a separately resizable buffer. Apply the lifetime rules above to a
different question. A slice, repetition or concatenation can escape,
be sorted or have its elements replaced and still have a stable length.
For such a site place header and elements in one block. An interior data
address must never go to GC_realloc. Recheck the exposure and producer
in the physical verifier and tag this capacity as ineligible for growth.
Atomic storage is valid only when the payload has no outgoing pointers.
Short local slices can instead use budgeted caller or frame storage,
with an exact managed allocation on spill. Resized aliases, unknown
effects and builders with approximate sizes keep their growable buffers.

## Complex numbers and scalar extension calls

[CPython #124829](https://github.com/python/cpython/pull/124829)
distinguishes adding a real scalar from adding a pair containing positive
zero. Preserve operand direction, signed zeros and infinity recovery.
[Codon](https://github.com/exaloop/codon/blob/e0cf82cc62ac48e70a458a2d4c6886410482be51/stdlib/internal/types/complex.codon)
also specializes integral powers. Keep Python's final identity product
where dropping it can change zero signs. [CPython #101492](https://github.com/python/cpython/pull/101492)
and [#124299](https://github.com/python/cpython/pull/124299) illustrate
the transition to argument-specific math errors. Preserve the special
case for logarithms of large integers. Use the same evaluation order
and Lanczos coefficients as CPython 3.14.5 for lgamma.

### Text operations at the native boundary

[CPython #107374](https://github.com/python/cpython/pull/107374)
weighs whitespace tests, line splitting and the cost of materializing
intermediate strings. [#156659](https://github.com/python/cpython/pull/156659)
shows why the Unicode default cannot replace an explicit character set.
Keep line boundaries, Python whitespace and explicit delimiters distinct.
Use the same typed traversal as sequence construction for joins, with a
direct two-pass path over homogeneous native storage. A producer that
raises after yielding an incompatible item must still run.

### Synchronous context management

[ty #23136](https://github.com/astral-sh/ruff/pull/23136) discusses why
a possible boolean result is insufficient evidence of suppression.
[CPython #131851](https://github.com/python/cpython/pull/131851) and
[#150911](https://github.com/python/cpython/pull/150911) cover special
lookup and the vulnerable interval at successful entry. CPython 3.14.5
loads exit before enter. Codon
[`a5c07f08`](https://github.com/exaloop/codon/blob/a5c07f08/codon/parser/visitors/typecheck/error.cpp)
also saves the exit callable before entry, then protects assignment.

Imre uses existing class protocol lookup and protected exits. Each manager
adds a lexical cleanup region. Evaluate the return's truth only when an
error is pending. A false result rethrows the captured error. Failure in
the cleanup propagates to the enclosing handler. A traceback that is only
inspected for presence or class needs no frame allocation. Native frame
walks, traceback identity, asynchronous managers and unstable descriptors
remain outside this implementation. The `with-*` differential cases cover
normal, exceptional, loop and generator control flow, including a failed
target binding before the suite runs.

### Mapping defaults

[CPython #158899](https://github.com/python/cpython/pull/158899) discusses
retaining a lookup position through insertion. Imre can use one typed
bucket probe for both `setdefault` and ordinary assignment. A resize
invalidates the saved bucket, so probe again only on growth. A hit keeps
the original key and position. Evaluate the Python default before lookup.
Only a missing key stores it. A returned mutable default must alias the
stored value. The mapping and table regressions exercise both ordered and
unordered storage and packed set membership.

### Typed streams

[Codon's file implementation](https://github.com/exaloop/codon/blob/e0cf82cc/stdlib/internal/file.codon)
illustrates why lookahead belongs to the stream. Sharing offsets across
direct reads and iterator pulls also preserves aliases. [Codon #859](https://github.com/exaloop/codon/pull/859)
addresses flushing. Use an explicit close on lexical exits and a finalizer
only as a backstop. [CPython #161200](https://github.com/python/cpython/pull/161200)
discusses two-character newline searches. Use libc memchr for single-byte
terminators. Preserve a terminal CR across fills when pairing matters.
Do not perform unchecked wide loads past a buffer boundary.

The compiler emits the stream module only for a live file layout.
The opening site chooses access, codec and newline policy. The result
shares one typed iterator ABI and resource token across bound methods,
iteration and context exits. A line in one buffer borrows immutable
bytes. A crossing line collects only its own pieces. The file tests
compare isolated directory contents as well as stdout. They found a
qualification discrepancy in printing a caught native exception class.

The supported subset uses blocking regular files with text paths,
known r/w/a/x modes, optional t or b, standard buffering, strict UTF-8,
ASCII or Latin-1, and all five newline settings. Nonblocking I/O,
read/write update modes, seek cookies, custom openers, rich error payloads,
exact decoder error offsets and deterministic destruction outside explicit
close or context exit remain open. Importing all of Python's io.py needs
additional native types and ABC registration.

### Native class identity and exception ancestry

[CPython #136844](https://github.com/python/cpython/pull/136844)
distinguishes C3 resolution from the choice of a storage base. Check both.
Use the shared ty C3 routine for source classes, exception bases and
mixins. Keep native ancestry only for classes that need it. Builtin error
classes follow the 3.14 hierarchy, including both parents of
`io.UnsupportedOperation`. Distinct storage contributors such as
`AttributeError` and `OSError` conflict. The whole-program tests check
those conflicts separately from duplicate bases and inconsistent C3.

The [ty narrowing discussion](https://github.com/astral-sh/ruff/pull/26804)
considers overlap through a hypothetical common subclass. For a caught
exception, use the actual class descriptor. A module or class name cannot
serve as identity. A pointer to immutable metadata replaces the previous
name pointer. One closed ancestry relation serves handlers, isinstance,
issubclass, class identity and generator termination. The verified static
class path still requires a single definition per execution. The
[metaclass design](https://github.com/astral-sh/ruff/pull/24550) also
explains why silently accepting arbitrary class keywords would be unsound.

Coverage includes simple user exceptions with inherited construction and
zero or one positional argument. Custom construction hooks, arbitrary
instance fields, multi-argument payloads, richer builtin attributes,
exception groups and traceback objects still need work. Validation used
29 differential cases at O3 under ASan and UBSan in both integer policies,
three sanitized CPython ast cases and 100 Rust tests. The live function
counts stayed fixed at 407 and 577. Class-site issues fell from 177 to
121 on Black and from 233 to 149 on pytest.

## Scopes shared with ty and precise exception exits

[Ruff #26568](https://github.com/astral-sh/ruff/pull/26568) shows why the
first clause alone cannot classify an async generator. [Ruff #27471](https://github.com/astral-sh/ruff/pull/27471)
distinguishes actual exception points from possible definitions.
[CPython #130235](https://github.com/python/cpython/pull/130235) explores
the interaction of an inlined comprehension, cell bindings and locals.
The [fork](https://github.com/sharifhsn/ruff/commit/9261dab98625b0068b4c55c7391769dbf41e054e)
keeps the checker classification and exposes the independent runtime
frame decision. Imre uses scope-qualified SSA definitions for eager
bindings and existing generator frames for lazy ones.

Minimal differential cases caught a lost finally, then a premature
release while a traceback was active. The handler-exit cases cover
re-raise, return, suppression, StopIteration conversion and borrowed
aliases. The final checkpoint passed 23 native cases at O3 with ASan
and UBSan in both policies, 134 targeted Rust tests and 125 ty core
tests. The compactness check caught a padded guard and optional keyword
index. Storing the guard in the operation tag and reserving zero for
absent keywords restored the 8-byte operation and 24-byte instruction.

## Ordered slots

The [NotImplemented discussion](https://github.com/astral-sh/ruff/pull/30898)
considers annotation conventions and when a result can be discarded.
For compilation the actual returned singleton decides. The [in-place
fallback discussion](https://github.com/astral-sh/ruff/pull/31620),
[signature mismatch](https://github.com/astral-sh/ruff/pull/23477)
and [comparison results](https://github.com/astral-sh/ruff/pull/28045)
explain why a missing method, an exception and a non-boolean result
must remain distinct. Imre uses bounded pairs, ordinary calls and a
verified lookup order. A differential in-place loop caught premature
widening. A negative analysis test invalidates the subclass override
after resolution. 56 Rust checks and 21 O3 ASan/UBSan native cases in
both policies passed. Chaos reached 21 functions instead of 16. Its
unbounded values fell from 183 to two. The Black and pytest probes
had unchanged reach at this checkpoint.

## Reusing the format parser

Ruff's [format parsing](https://github.com/astral-sh/ruff/pull/1803)
and [tuple ambiguity](https://github.com/astral-sh/ruff/pull/11019)
separate a parsed conversion from the question of how many values the
right operand supplies. Use the solver for the latter. Preserve escaping
for existing users, including [repr](https://github.com/astral-sh/ruff/pull/31603).
The [fork feature split](https://github.com/sharifhsn/ruff/commit/02f4e34b49f52bd28913040760d2f91897b47044)
keeps the literal crate's default features and lets the optimizer depend
only on the parser, bitflags and itertools. The AST bridge opts into escape.

With the same local checkout, edit profile and two build workers, enabling
the original dependency selected a fresh AST/ICU feature graph. The
optimizer build took 42.11 s and the subsequent compiler build took
301.28 s including ty. The restricted feature set took 13.01 s and
12.88 s respectively, reusing the existing ty artifacts. These are
observations of dependency invalidation on a warm worktree. They do
not estimate a clean build speedup. A later change through the IR
and code generator took 22.02 s. Use `tools/ruff_dev.py` with
`build --profile edit --timings -p imre-opt` followed by the same command
with `-p imre-compiler`. Check the compiled crate lists as well as elapsed time.

Eleven native interpolation probes passed at O3 with ASan and UBSan
under both policies. The extra cases caught nonfinite zero padding
and a disconnected normal continuation on argument count errors.
57 focused Rust checks passed. Ruff's literal suite passed 29 tests
with the defaults and 23 without them.

## Selection and callback order

[Codon #505](https://github.com/exaloop/codon/pull/505) and its
[builtins](https://github.com/exaloop/codon/blob/e0cf82cc62ac48e70a458a2d4c6886410482be51/stdlib/internal/builtin.codon#L74)
use an iterator seed and a comparison for each later candidate. Recomputing
the prior winner's key would repeat observable Python calls. The CPython
[proposal to skip singleton keys](https://github.com/python/cpython/pull/121294)
was closed without merging. [Explicit key=None](https://github.com/python/cpython/pull/8328)
is a separate case. CPython 3.14.5 executes one key per element, including
the first. A throwing key leaves the next value of a shared iterator intact.

The common expansion pass can now select a single native alternative from
a finite call target set. Its guard narrows the remaining possibilities on
the residual edge. Calls, conversions, projections, iterator steps and
handler edges stay in semantic IR. The two extrema share the same step
as the numeric and short-circuit folds. Only a projected loop carries a
second accumulator. Literal set cardinality accounts for duplicate keys.
Discovering an insertion by alias reopens a previously empty cursor.

22 selected O3 sanitizer cases passed under both policies. 68 focused
Rust tests passed. The full Chaos image matches CPython's SHA-256
`02824530e4f075c38375c5681d6590977bd6ffb2ac93a651a15ea2d2bc286cbf`.
The Codon program produced 22,890,191 bytes. Transcoding UTF-8 to Latin-1
gives the correct length but still differs at 1,083,171 pixels. There is
no comparable speed ratio. Callgrind on a 256², 15,625 iteration input
counted 209,635,362 instructions. GC_malloc_kind alone accounted for
44,441,698 exclusive instructions, and Spline.__call__ for 41,959,760.

## Allocation identity after widening

The points-to set and the nominal kind have separate precision limits.
When only the former widens, the existing constructor index supplies a
conservative set of possible origins for concrete records. Include
all sites per concrete class, even constructors with an ambiguous
initializer. Lifetime and region summaries share the query. It cannot
prove uniqueness, freshness or the target of a call. Unknown containers
and incomplete constructor metadata stay conservative.

This recovers the distinction between capture and return in
[Codon #33](https://github.com/exaloop/codon/pull/33) after large joins.
On Chaos, five widened values previously marked 82 sites unknown. One
remains unknown and 26 sites select stack storage. A 42-object test checks
both halves of the proof, including that retained objects cannot become
frame-local. All 99 whole-program tests passed. The [paired measurement](../../benchmarks/rewrite/README.md#chaos-output-and-allocation-costs)
records both policies and the remaining hot allocation costs.
