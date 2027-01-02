# Compiler goals and acceptance criteria

Imre compiles Python into native programs. This roadmap applies across
compiler, runtime and benchmark work. A passing component test gives evidence
for that component. Only a complete application run establishes application
compatibility.

## Engineering priorities

Maximize useful progress per engineering hour. Use the [scorecard](rewrite/scorecard.md)
to identify shared constraints across workloads. Profile dominant costs,
keep the local Ruff checkout and Cargo feature set warm, and aim for
seconds to a useful test result. Use a minimal reproducer during edits,
focused differentials when a capability lands, broader regression checks
at architectural checkpoints and comprehensive verification before
release. Retain negative evidence and separate correctness from throughput.

## Priorities

Ordinary feature development is suspended for the architectural rewrite.
The [reference audit](rewrite/audit.md), [research](rewrite/research.md),
[decision and invariants](rewrite/architecture.md) and [measurements](../benchmarks/rewrite/README.md)
supersede earlier implementation and migration plans. The old compiler is
available from the verified recovery tag. Intermediate revisions may break
builds. Keep tests, benchmarks and adverse evidence independent. Commit
recoverable checkpoints to public main. Remove superseded implementations
and abandon a design when counterexamples or profiles warrant it.

1. **Build a coherent whole-program compiler.** Use semantic SSA with
   explicit failure paths, a common fixed point, bounded specialization,
   selective capabilities, late layout and verified physical lowering.
   Keep edits cheap and measurements reproducible.
2. **Restore correctness and coverage.** Stress the architecture with
   Go, numerical loops, Black and dependencies, and the AST differential
   suite. Restore remaining behavior against the independent tests.
3. **Beat Codon on every applicable benchmark.** Review current Imre,
   Codon's current implementation and its change history. Evaluate each
   applicable optimization independently. Run both compilers on comparable
   inputs, validate the full result against an independent reference and
   repeat measurements in balanced order. Keep losses, exclusions, wrong
   results and unsupported inputs visible. Recheck earlier wins after
   changes to shared code. See the [method](../benchmarks/codon_native/README.md),
   [architecture notes](../benchmarks/codon_native/ARCHITECTURE.md),
   [initial results](../benchmarks/codon_native/results/2026-12-31/README.md) and
   [reference release comparison](../benchmarks/codon_native/results/2027-01-01/README.md).
4. **Compile and run unmodified Black.** Preserve
   the upstream parser, semantic equivalence check and stability check. Use
   CPython Black as the oracle for files, modes, diagnostics, exit status
   and repeat formatting. Test real repositories. [The Black harness](../benchmarks/black/README.md)
   separates tokenization, syntax trees, visitors and safety checks from
   the full command line.
5. **Exceed Ruff formatting performance.** Once Black is correct and the
   Codon goal is met, time full formatting runs, including startup and I/O,
   on fresh copies of the same repositories. Record output differences
   between Ruff and Black independently of the Imre correctness comparison.
6. **Run unmodified pytest and substantially improve on CPython pytest.**
   After the higher priorities, use real test suites to exercise assertion
   rewriting, discovery, decorators, fixtures, plugins and execution. Compare
   collected node IDs, outcomes, assertion introspection, tracebacks, other
   diagnostics and exit status. Separate startup, collection and execution
   from end-to-end time. Measure peak memory and report versions, plugin
   inventory, options, cache state and the distribution of repeated samples.

## General semantics before specialization

Every accepted feature needs a general native implementation. The checked
IR expresses the semantics, including operand evaluation order, failure
edges and ownership. Optional specialization consumes shared semantic facts. A failed
proof leaves ordinary lowering available. Turning those passes off must
preserve accepted programs and observable results. Never substitute an
interpreter, a universal Python object representation, a package-specific
branch or a benchmark shortcut.

Review generality as examples arrive. In particular, test
an operation across module and function boundaries, with local aliases,
reordered keyword arguments, equivalent control flow and values outside
the fast path. Check that a source transformation only affects optimization
opportunities. A verifier checks IR consistency. Differential tests must
also exercise assumptions behind a rewrite.

Keep native scalar payloads and fixed record layouts. Resolve known members
by direct offset. Where names vary at runtime, generate metadata describing
names, slots, payload kinds and presence. Use one schema for every payload kind.
Use typed dictionaries for extra names and closed tagged unions for
mixed payloads. Allocate extra storage only on the first observable write
that needs it. Static programs must carry no extra dynamic storage.
Preserve missing versus present-with-None, deletion, repeated assignment,
reference identity and cleanup on exceptions.

## Shared analysis and runtime boundaries

Use ty's semantic index for names, scopes and type evidence. The compiler
owns proofs of layout, reachability, identity, mutation, escape and lifetime
across the linked program. Carry those facts through calls, joins and
recursive copies. Expose the same facts to field reads, protocol dispatch,
borrowing, cycle handling, allocation and reflection. See the
[capability matrix](native_capabilities.md) for required observations.

Select the cheapest proven representation per use. A closed set of targets
can use a typed union or a generated dispatch table. Keep fallback paths
native and scoped to the capability being used. For recursive mutable
graphs, investigate dense arenas with stable handles where aliases and
lifetime allow. Retain ownership when a child, parent or iterator can escape.
Preserve Python exceptions and cleanup at calls, yields and early exits.

Compile Python library code from source. Implement required C primitives
with native libraries or Rust. Review the rationale, tradeoffs and rejected
alternatives in upstream pull requests before changing or reusing their
designs. Credit those designs and record the exact revision used.

The normal integer contract is Python arithmetic. Keep opt-in semantics
such as wrapping arithmetic separate in the CLI, build fingerprints,
documentation and measurements. Use Python-correct runs for the scoreboard.

Keep incremental semantic state, reachability, independent code generation
units and fingerprinted artifacts. Measure cold and warm compiler builds,
per-stage time, hot instructions, allocations, peak memory and complete
deployment size. Use [profiling](../benchmarks/PROFILING.md) to identify a
cost before optimizing. Remove unused runtime components at link time.
Follow the [iteration policy](iteration.md) to select tests during editing
and verify broader changes at a checkpoint.

## Syntax tree design

Keep a compact, per-file arena and parallel source ranges. Generate a single
attribute resolution schema for fields, locations, metadata, direct access,
`getattr`, `hasattr`, assignment and deletion. A field named `lineno` on
`ast.TypeIgnore` is data even though that class has no location attributes.
Continue compiling compatible parts of CPython's Python-written `ast.py`.
Validate both fast and reflective access against CPython.

Keep traversal cheap on unmodified trees. Evaluate lazy mutation overlays,
persistent trees and arena rewriting for replacement, insertion, deletion,
shared subtrees and stable Python identity. Repeated reads of a child list
must eventually expose the same mutable object. Editing via an alias must
update every observer, while rebinding a parent field must leave a retained
old list intact. Test cycles, cross-file references, missing fields and
exceptional exits. Full mutation support can follow the Black work.
Use the flat parser in the Ruff fork and share its compact rows and ranges. See [implementation and limitations](python_ast.md).

## Evidence to keep with a change

- Add independent regression tests with equivalent source variants, boundary
  values, exceptions and ownership checks.
- Compare CPython, Imre with `--plain-native` and optimized Imre. Exercise
  the IR verifier and AddressSanitizer where applicable. Keep LLVM's
  optimization level separate from the compiler's specialization switch.
- For an optimization, prove the general path still works and measure the
  benefit against it. Prefer removal or consolidation when a second
  implementation brings no reproducible benefit.
- Document exact source and toolchain revisions, inputs and hashes, build
  flags, execution commands, resource limits, raw samples and remaining
  limitations. Report correctness before speed and distinguish current
  measurements from historical results.

## Whole-compiler representation work

Keep **all** parser, AST, semantic and ty dependencies together on the
flat AST in [the experimental fork](https://github.com/sharifhsn/ruff).
Remove old parser versions, intermediate trees, conversions and temporary
adapters. Prefer compact IDs, side tables for
source ranges and direct arena traversal. Study prior discussions and
rejected designs. Develop ty directly in the same fork as Ruff. Use ty
for shared lexical and semantic queries such as [nested module lookup](rewrite/research.md#which-module-bindings-need-shared-storage).
Keep investigating deeper integration of whole-program facts while
preserving parallelism, dependency precision, diagnostics and semantics.
Record cold, warm, single-edit and Rust development timings, peak memory
and artifact sizes for the baseline and rewrite checkpoints.

Measure current wrapping arithmetic first. Use comparable signed-width
Codon and independent CPython outputs. Compare time, instructions, generated
code, allocation, reference-count traffic, memory and artifact size. Keep
relaxed results separate from the default scoreboard. Implement a signed
64-bit policy covering operations, powers, shifts, division, conversions,
mixed numbers, hashing, loops, calls, fields and collections. Use native
words without bigint management wherever the ABI permits. Document all
edges, avoid LLVM undefined behavior and keep Python integer semantics by
default. Preserve automatic proofs even when no assumptions are enabled.

Share explicit policy selection, lowering and cache identity. Evaluate
relaxed floats, proven or assumed bounds, reduced checks, closed-world
knowledge, allocation and ownership separately. Require an observable
contract, independent measurements and cache separation for each exposed
assumption. Fix compiler defects directly.
