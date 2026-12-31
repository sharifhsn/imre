# Python syntax trees on Imre

`imre_ast::python_ast` parses Python source with the same native Ruff parser
as the compiler. CPython supplies the field schema at development time and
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

The compiler still uses the pinned Ruff revision in Cargo.lock. The
projection visits its syntax once, then releases that tree. Both layouts
exist during conversion. A future direct arena parser could remove this
peak memory cost. The builder visits children before publishing a parent
and discards the entire arena on failure. It does not speculate, so it
does not need the parser's checkpoint and rewind mechanism.

A borrowed view combines a file reference and an ID. Check numeric IDs at
the file boundary. A child handle is meaningful only in its original file.
Operator and context nodes are singletons within the arena. Clearing an
optional text field updates its slot in place. Source locations use 1-based
lines and 0-based UTF-8 byte offsets. Type comment recognition reads real
comment tokens and allocates a side table only when requested.

## Reproduction

Use CPython 3.14.5 and the repository checkouts described in
[the Black benchmark](../benchmarks/black/README.md). At the repository root run

```sh
python3.14 -IB tools/ast_schema.py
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

On 2026-12-31, 374 comparisons passed with 1,126,717 matching traversal
records. That covers 166 files from Black, Ruff, uv and CPython in both type
comment modes plus 42 smaller probes. This measures the parser projection.
The full Black program, its equivalence walk, and formatting performance
require separate end-to-end checks.
