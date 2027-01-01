# Python syntax trees on Imre

`imre_ast::python_ast` parses Python source with the flat Ruff parser from
[Micha Reiser’s PR 29817](https://github.com/astral-sh/ruff/pull/29817). CPython supplies the field schema at development time and
acts as a differential oracle in tests. Neither building Imre nor parsing
a file requires a Python interpreter.

## Storage and lifetime

The design follows [Ruff PR 29817](https://github.com/astral-sh/ruff/pull/29817)
at [1720ef0](https://github.com/astral-sh/ruff/tree/1720ef03997ae951aa668afcbf83a409741a62f5/crates/ruff_python_ast/src/arena).
A file owns its nodes. A compact ID addresses a 16-byte row, while an
8-byte source range lives in a parallel column. Zero encodes an absent
child. Short rows hold up to three operands inline. Wider records and
variable-length lists share a pool of 32-bit words. Identifiers share a
UTF-8 buffer. Only literal fields require a tagged scalar. No per-node
attribute dictionary or per-edge reference count is needed.

The runtime parser, syntax views and source offsets come from
[the same fork revision as ty](https://github.com/sharifhsn/ruff/tree/591ce9d856ba5c02ddc33de5245d77cdc51380cf).
The lowerer walks borrowed handles and list iterators. It never constructs
a recursive boxed Ruff tree. The Python-facing arena is a separate schema.
For example, Python represents parameter defaults separately, splits keys
from values in dictionary displays and exposes shared operator singletons.
The builder publishes a parent after its children and drops the whole
destination on error. The compact input and destination coexist while this
conversion runs. Peak memory still includes both.

## Compiler syntax and incremental analysis

The parser, code generator, semantic index, ty and runtime all use one
Ruff dependency graph. The compiler keeps a borrowed view of each parsed
module while visiting it. The views carry an arena and a typed row ID,
with source offsets in a separate table. For nodes that outlive a visitor,
[`Syntax<T>`](../crates/imre-compiler/src/syntax.rs) retains the parsed
revision alongside ty's typed node reference. A copied method can share
the original class arena. Rewritten classes have their own tree, shared
by their method handles. Replacing the body or parameters constructs the
changed subtree with a builder. A child from a different arena is rejected
even when both the kind and byte range match.

This matters for incremental checking. A caller can rebuild a call with
a different keyword of the same length. Reusing the original expression's
inferred type by offset would apply a fact about another call. Resolve
source identity through the current parsed revision before asking ty for
a semantic fact. Source ranges still locate diagnostics. For expression
and statement sequences, keep the original lists and iterate their views.
A single target or a subscript with one argument can be handled directly
without inventing a tuple or copying a list.

Reparsing the same file can change the address of its arena. A verbatim
copy can also move a node to a different row. The [rewrite builder](https://github.com/sharifhsn/ruff/blob/591ce9d856ba5c02ddc33de5245d77cdc51380cf/crates/ruff_python_ast/src/arena/rewrite.rs)
keeps source keys in an opt-in side table. Ordinary parsing allocates no
table. Use a destination ID to traverse and a source key to locate a
candidate operand in the semantic index. Check the candidate against the
current syntax, including its range, kind and fields. Replacements and
their changed ancestors lose the original keys. Unchanged siblings keep
theirs. This preserves builtin lookup in generator bodies when a pass
rewrites the return annotation. A newly synthesized load at the same
offset has no key.

[Per-definition inference](https://github.com/astral-sh/ruff/pull/12269)
explains the cost of duplicating expression maps. Imre uses ty to resolve
bindings, definitions, reachability and expression types. Layout, escape
and dispatch proofs also depend on the set of actual callers, optimization
policy and storage choices. Imre owns those decisions. A more precise
incremental interface should depend on a callee's observed effects and
result domain so unrelated edits need not invalidate the proofs.
[Child-reference validation](https://github.com/astral-sh/ruff/pull/30624)
motivates validating IDs when they enter an arena and retaining checks at
external and cross-arena boundaries.

The fork ports [stub replay](https://github.com/sharifhsn/ruff/commit/51d6e409)
and [star import handling](https://github.com/sharifhsn/ruff/commit/c91f079d).
The regenerated stub index is versioned for this layout. A cache miss
indexes from the source. Rebuild it with
[`tools/preindex-blob.sh`](../tools/preindex-blob.sh) when changing the fork.
Use `TY_PREINDEX_VERIFY=1` to cross-check the replay.

Inspect `cargo tree --locked -p imre-compiler --edges normal` and
`cargo tree --locked -p imre-runtime --edges normal` separately.
The runtime opts out of the compiler-only code generator and standard
library tables. Cargo can unify features in a workspace build.
The [first migration stage](../benchmarks/codon_native/results/2027-01-01/frontend/README.md)
records the earlier runtime-only baseline. The [compiler migration](../benchmarks/codon_native/results/2027-01-01/frontend/flat/README.md)
measures the effect of moving semantic analysis to that graph as well.

## Python-facing handles

A borrowed view combines a file reference and an ID. Check numeric IDs at
the file boundary. A child handle is meaningful only in its original file.
Operator and context nodes are singletons within the arena. Edits live outside the original
rows. Source locations use 1-based
lines and 0-based UTF-8 byte offsets. Type comment recognition reads real
comment tokens and allocates a side table only when requested.

## Compiling the Python interface

The frontend resolves `ast` classes against the generated class hierarchy.
A known node kind and a field selected at runtime have separate static
types. A fixed field such as `Tuple.elts` lowers to a typed access. A
dynamic `getattr` receives a tagged view. Tests such as `isinstance(x,
ast.Tuple)` narrow that view to a node kind, so subsequent operations use
the known layout. The operation table in
[`operations.rs`](../crates/imre-ast/src/python_ast/operations.rs) generates
both the compiler declarations and the runtime exports.

The runtime retains the arena once per live handle. A field or item view
records its parent ID and schema index. Node identity compares the arena
and node ID. Access to list fields currently materializes a list of handles.
Strings that would otherwise alias a mutable text slot are snapshots.
Clearing an optional text field is visible to other views of the node.

The compiler builds CPython's Python implementations of `iter_fields`,
`iter_child_nodes`, `walk`, `increment_lineno` and the loop in
`NodeVisitor.generic_visit` as native functions. The extraction script
checks the hash of CPython 3.14.5's `Lib/ast.py`, adds static annotations
and moves the local deque import to module scope. The bodies still use
ordinary generators and a deque. The generated source and PSF license are
checked in. [The parser comparison](../benchmarks/black/README.md#compile-the-parser-entry-points)
exercises these functions through native code.

A visitor with ordinary `(self, node) -> None` methods uses a closed
dispatch table. The compiler chooses the matching `visit_Kind` method
or uses the generic walk with a typed callback. A union of node kinds
uses the same one-handle representation. Tests of immutable children
can refine their types along a path. Rebinding the root invalidates
the corresponding facts. Visitors with custom attribute lookup are
outside this subset.

[The equivalence comparison](../benchmarks/black/README.md#validate-the-compiled-equivalence-walk)
exercises Black's Python parser and normalization code before and after
safe formatting and checks the native output against CPython byte for byte.

## Attribute edits and reference semantics

Read a selector from the actual kind's generated schema. A field has
priority over a same-named location. For example, `TypeIgnore.lineno`
is a field even though the node has no source span. Both direct reads and
`getattr` consult [the same selector](../crates/imre-ast/src/python_ast/attributes.rs).
`hasattr` tests whether a read would find a value. The metadata tuples
come from the class schema and stay unchanged by instance deletion.

The [sparse edit table](../crates/imre-ast/src/python_ast/edits.rs)
belongs to the file. Its empty representation is one null pointer per
arena, with no extra words in a row. The first successful edit allocates
storage keyed by node ID and selector. A read on an unedited file takes
a presence check before reading the parsed payload. Text, integers and
`None` can replace compatible declared values. Deleting a required
field hides it. Deleting an optional field or either end coordinate
exposes the class default of `None`. Deleting either a second time raises
`AttributeError`. A subsequent write reestablishes instance presence.
A missing field and a present `None` have different behavior with
`getattr(node, name, default)`. The default expression still runs in both
cases. Location edits leave the original source byte range available for
diagnostics.

Python identity and tree rewrites need different operations. Existing
node aliases share the file and ID, hence observe the latest edit.
Scalar results capture the value they read. A retained view of a parsed
list or constant can still read its original payload after deletion.
This does **not** give the materialized lists full alias semantics. Code
that mutates a list through one read and expects another read to see the
change remains outside the current subset. Other limits include arbitrary
extra instance attributes, changing field types, metadata overrides,
subtree assignment, cross-file references and a full `NodeTransformer`.

For mutable children the next unit of identity should be a list,
independent of which parent currently references it. A first observable
list read can materialize a handle backed by compact IDs. An in-place
splice updates that same list. Rebinding a parent selector must leave
existing views of the previous list intact. Each insertion must validate
the child's kind and owning file. An ID alone cannot refer to a different
file. Storing handles with strong back-edges to their own file would
create ownership cycles. Keep same-file edges as IDs and define ownership
and cycle handling before supporting cross-file graphs. These are design
constraints for the remaining work.

## Sources and implementation choices

- The [arena introduction](https://github.com/astral-sh/ruff/commit/816aeb99e44984fa4d7c53b8c5ebb6c13c3c5fe0)
  in Ruff PR 29817 separates typed build handles from borrowed views.
  [Storage](https://github.com/astral-sh/ruff/blob/1720ef03997ae951aa668afcbf83a409741a62f5/crates/ruff_python_ast/src/arena/storage.rs)
  packs disjoint row and range columns in one allocation. Imre keeps two
  safe vectors and the same separation on the read path. The generated
  accessors, kind checks and visitor walks suggest putting layout facts
  in the schema, with independent traversal policies. CPython field
  order can differ from token order, especially for call arguments.
- Ruff's [parser](https://github.com/astral-sh/ruff/blob/1720ef03997ae951aa668afcbf83a409741a62f5/crates/ruff_python_parser/src/parser/mod.rs#L171)
  emits build IDs and freezes a finished tree. Its [builder](https://github.com/astral-sh/ruff/blob/1720ef03997ae951aa668afcbf83a409741a62f5/crates/ruff_python_ast/src/arena/mod.rs#L865)
  tracks coordinated lengths, uses scratch buffers, reserves against
  parser progress and interns names. Later changes
  [validate children](https://github.com/astral-sh/ruff/commit/f85cfe08ea76a1963284804075ccb53b65d257b9)
  and [restore list state on unwind](https://github.com/astral-sh/ruff/commit/8526124de8a2fda1c54fd672da0986b669418698).
  [Parser recovery](https://github.com/astral-sh/ruff/pull/29817#discussion_r4415619408)
  is why the adapter waits for a successful parse before exposing any
  Python IDs. A partially parsed tree can contain abandoned nodes.
  [The downstream migration discussion](https://github.com/astral-sh/ruff/pull/29817#issuecomment-7983233962)
  also highlights why mutable consumers need an explicit editing model.
  Measure input parsing, schema conversion, peak live bytes and subsequent
  traversal independently when evaluating a fused builder.
- Ruff's [rewriter](https://github.com/astral-sh/ruff/blob/1720ef03997ae951aa668afcbf83a409741a62f5/crates/ruff_python_ast/src/arena/rewrite.rs)
  emits replacement nodes into a destination builder.
  [Rowan](https://github.com/rust-analyzer/rowan/blob/e3640be87f7e147350cea3f16c3f9fd928225ed3/src/cursor.rs#L371)
  can rebuild an ancestor path while sharing unchanged green nodes.
  Both designs fit producing a separate tree for a compiler pass.
  [CPython's transformer](https://github.com/python/cpython/blob/5607950ef232dad16d75c0cf53101d9649d89115/Lib/ast.py#L555)
  assigns into an existing list slice, so publishing a fresh root alone
  would lose observable aliases.
- [Roslyn](https://github.com/dotnet/roslyn/blob/3d56c95bad984d562e02812340f7f0b9c7d11723/src/Compilers/Core/Portable/Syntax/SyntaxNode.cs#L137)
  creates contextual child wrappers on demand. This supports keeping
  parent and position data off the hot row. The
  [Oxc allocator](https://github.com/oxc-project/oxc/blob/20200fc5c185002a22ce90edba06400a5e336803/crates/oxc_allocator/src/allocator.rs#L13)
  grows in chunks to keep references stable. Imre can keep contiguous
  vectors because its handles retain the file and address nodes by ID.
  Columns may move during construction without invalidating an ID.

## Reproduction

Use CPython 3.14.5 and the repository checkouts described in
[the Black benchmark](../benchmarks/black/README.md). At the repository root run

```sh
python3.14 -IB tools/ast_schema.py
python3.14 -IB tools/ast_traversal.py
git diff --exit-code -- crates/imre-compiler/stdlib/ast_traversal.py
git diff --exit-code -- crates/imre-ast/src/python_ast/generated.rs
cargo test --locked -p imre-ast --lib python_ast
cargo build --locked -p imre-ast --example python_tree
python3.14 -IB tests/ast_differential.py target/debug/examples/python_tree --inputs /path/to/checkouts
```

Omitting `--inputs` runs only the small cases. The executable reads source
from standard input and traverses the native tree. The Python test traverses
the CPython tree independently and compares every kind, field name in schema
order, scalar type and value, list length, absent child, and source location.
It compares floats by bits and compares syntax rejection separately from
native process failures. It does not compare error messages.

On 2027-01-01 the flat parser matched CPython in **386 comparisons**
and 1,127,237 traversal records. That covers 166 files from Black, Ruff,
uv and CPython in both type comment modes plus 54 smaller probes. The
original 374 cases still matched on all 1,126,717 records. The additional
12 check parenthesized annotations, implicit generator parentheses, debug
f-strings, class and mapping patterns and exception groups. These results
measure the parser projection. Full Black and formatting performance
require separate end-to-end checks.
