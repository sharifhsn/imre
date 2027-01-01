# Audit of the reference compiler

The recovery point is [pre-rewrite-2027-01-01](https://github.com/sharifhsn/imre/tree/pre-rewrite-2027-01-01),
commit `c74d7a312d57e556293d51c8844caca1968f6b7a`, tree
`626347e8e39e45588d5f149644beb62e16d1bdd5`. The annotated tag was
verified on the public remote, including its peeled object. The separate
`pre-rewrite-experiments-2027-01-01` tag at `f15db14b09a2204ad715920babb56dc3664db382`
saves six in-flight files. Experiments were interrupted, have no validation
claim and are outside the baseline. To reproduce in isolation, fetch the
tag and use `git worktree add --detach ../reference pre-rewrite-2027-01-01`.
Check the full commit and tree with `git rev-parse HEAD HEAD^{tree}` there.

[Raw measurements and reproduction](../../benchmarks/rewrite/README.md)
are separate from this diagnosis. Paths below refer to [the reference
sources](https://github.com/sharifhsn/imre/tree/c74d7a312d57e556293d51c8844caca1968f6b7a/crates/imre-compiler/src).

## Coupling

`python3 benchmarks/rewrite/surface.py` reads a Git object, including
test code and comments. It counted 420 compiler Rust files and 272,419 lines,
311 runtime files and 129,579 lines, and 37 AST files and 8,141 lines. The
repository also has 2,523 files in tests, 548 in benchmarks and 251 in docs.
The 21,816-line frontend and 16,999-line LLVM module are only a fraction of
the problem. Literal `ExprKind::` references occur 7,543 times across 355
files, `Type::` 13,453 times in 349 and `Builtin::` 3,744 times in 251.
These counts measure how widely details can leak. They do not count bugs.

* **Source and types.** `analysis.rs` already uses Salsa, ty and one flat
  parser. `syntax.rs` has to handle parsed and independently owned syntax.
  `frontend.rs` commits to expression types, signatures, field layouts and
  operator support during traversal. An imprecise callable can reject a
  program before the actual reachable argument set is known. For Black
  26.12.0 the first full entry failure is a Click decorator, with a command
  or function as possible results. A type checker can legitimately give that
  answer. The compiler needs the actual imports, decorator evaluation,
  reachable targets, captures and effects. Increasing annotation precision
  alone would still leave those decisions.
* **Meaning and storage.** `ir.rs` introduces tagged integer limits, nested
  expressions, statements and builtins. A source read can change category
  when the field is stored differently. Exceptional exits, joins, temporary
  owners and scopes have to be reconstructed by recursive walks and the
  backend. There is no shared program-point identity for a fact about the
  successful return from a failing operation.
* **Analysis.** `ranges.rs` treats many call results as unknown.
  `ranges/native.rs` scans writers, `borrows.rs` propagates record roots,
  stable aggregate paths have their own summaries and
  `policy/fields/bounds.rs` checks subscript evidence. `effects.rs` starts
  conservatively with fallible functions, leaving a mutually recursive
  component fallible even when no member can raise independently. Independent
  restrictions can be locally safe while their composition loses useful facts.
  `verify.rs` catches some late contradictions after choices have already
  affected acceptance.
* **Optimization.** `lib.rs` sequences specialization, policy-specific field
  rewrites and verification. `llvm/operations/indexed_walk.rs` also
  recognizes source-level loops. The order of those steps can determine
  whether a borrow survives. Testing all orderings would leave the structural
  dependency in place.
* **Iteration.** A small getter change took roughly 118 s in the warm
  development build on this worker. The [prior iteration study](../iteration.md)
  records substantial variance. Separate compilation of the semantic kernel,
  the parser-facing crate and code generation is a design constraint. A
  single aggregate CPU time for all dependencies cannot answer how long an
  edit takes.

## Failure to design out

The [recursive walk measurements](../../benchmarks/codon_native/results/2027-01-01/integers/words/recursive/README.md)
show roughly 11.9 billion instructions becoming 16.04 billion. Replacing
`Field` with `Builtin::WordField` hid a read-only field from one recognizer.
An extra 6,766,002 list retains and as many releases appeared. Teaching
the recognizer a second spelling recovered about 11.71 billion. See also
[the presence experiment](../../benchmarks/codon_native/results/2027-01-01/integers/words/presence/README.md).
That fix demonstrates causality for this regression. It cannot establish
why every remaining instruction differs from Codon.

In the replacement, analysis of a traversal consumes a field identity,
its reachable writes, the source of the borrowed list and the lifetime of
its root. A layout chooses the payload after those facts settle. Changing
a value from tagged to word may change cleanup instructions for *that
value*. It cannot change the identity of a neighbor list. Compare semantic
read sets, effect summaries and borrow decisions with both layouts. Add a
negative control that makes the recursive call replace the list through an
alias. That change must affect the proof. Mere equality of final stdout is
insufficient for this test.

## Assets to retain

Keep the flat parser and AST evidence, Python fixtures, benchmark input
hashes, correctness oracles, failing workloads, historical profiles and
incremental edit probes. Keep embedded Rust tests individually recoverable
through the reference object even when the types they construct disappear.
Keep useful native primitives with audited contracts. Retire the old
compiler as an active implementation. No dispatch to an old compiler,
interpreter or host Python can count toward recovered support.
