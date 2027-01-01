# Compiler design

Every accepted application follows one path through the compiler. Imre
resolves a closed import graph, types its operations, specializes them and
emits LLVM. Clang compiles the generated code and links it with Imre's
Rust runtime. [Compiler entry points](../crates/imre-compiler/src/lib.rs) ·
[Native-only policy](native-only.md) ·
[Goals and acceptance criteria](compiler_goals.md)

## Checking

Ruff parses Python, and ty supplies semantic queries and diagnostics.
Imre must determine function signatures, value representations and class
layouts across modules. If it can't lower the selected graph to supported
native operations, checking and compilation return an error.

A declared type constrains callers and writes. Inference can supply missing
types from call sites and expressions. Mutable aliases must share a
compatible layout. The [frontend](../crates/imre-compiler/src/frontend.rs)
records the result in [typed IR](../crates/imre-compiler/src/ir.rs).
A call records the order in which Python evaluates arguments separately
from the order in which the callee receives them. This preserves side
effects when a caller supplies keywords out of declaration order.

## Specialization and safety

[Range analysis](../crates/imre-compiler/src/ranges.rs) can show that an
operation fits in a machine word. [Borrow analysis](../crates/imre-compiler/src/borrows.rs)
can show when a callee leaves list storage or its owners intact. If these
proofs fail, the compiler can still emit checked arithmetic or retain a
reference. For example, a value read from a list must stay alive across a
callback that might remove it.

For `if key in d: value = d[key]`, the
[dictionary lowering](../crates/imre-compiler/src/llvm/operations/dictionaries.rs)
can use one lookup for both the branch and the assignment. The dictionary
and key must be bound locals, and comparing keys must not call user code or
raise. A hit retains the value, so it survives even if the next statement
deletes the entry. A miss leaves the dictionary and the destination alone.

A missing-key check followed by a float increment can also share one
lookup. This requires a separate proof that the default and increment
cannot raise or mutate the dictionary. For example, if Python inserts
`0.0` before evaluating `d[key] += 1.0 / n`, that entry must still be
present if the division fails. Imre keeps those operations separate.

In `for key in d: print(d[key])`, the iterator has already located
the entry. For a plain dictionary with string keys, Imre can ask the
iterator for an owned value alongside the key and skip the subscript.
It checks the entire loop body. Even a write *after* the last read could
rebind `d` for the next iteration. If an alias can write to the dictionary
or a call has unknown effects, the loop keeps its ordinary native lookups.

In `fields[1], last = fields[:2]`, Python must give `last` the
original second element. Imre can skip creating the slice if it
checks the clipped length and captures both values before the first
store. This applies to a literal forward slice of exactly the target
width. Exposing the reads can also let
[split-field analysis](../crates/imre-compiler/src/split_fields/text.rs)
replace the list of fields with spans into the input string. A column
containing comma-separated numbers can be parsed from its span. A
missing column still raises at the subscript, and a bad number still
raises at the conversion.

If the input is first trimmed with a literal ASCII character, the
scanner can work on the shorter span while recording offsets in the
original string. The runtime specializes the same scanner for ordinary
splits with a constant zero offset. Programs that use both forms
link two scanner bodies. Ordinary splits retain their original native
call signature and make no decisions about trimming.

In `a, b = map(int, line.split())`, Python converts a third field
before raising an arity error. It never converts a fourth. For a
short fixed unpack, Imre captures those first conversions in locals.
Split-field analysis can then borrow the words from the line. A bad
number among the fields that would be pulled still fails at the
unpack, before assigning either destination.

In `",".join(str(n) for n in range(stop))`, the
[join analysis](../crates/imre-compiler/src/frontend/row_joins.rs)
checks that `str` resolves to the built-in and acts directly on the
loop variable. With one unfiltered loop and a known nonzero step,
the range can use the integer-list formatter without building a list
of strings. It must finish conversions before allocating the result.
A late digit-limit error retains its conversion site and generator frame.

By default Imre specializes its IR even at `--opt-level 0`. For differential
testing, `--plain-native` skips optional Imre specializations while keeping
native lowering. The LLVM optimization level is independent.
Debug builds and builds using the `verify-ir` feature run the
[IR verifier](../crates/imre-compiler/src/verify.rs) after specialization passes.
It checks types and operation shapes. It does not validate the proofs behind
bounds-check elimination or borrowing.

## Native code and runtime

The [LLVM emitter](../crates/imre-compiler/src/llvm.rs) selects instructions
and runtime calls based on operand types. Small integers fit in a tagged
word. Larger integers use a reference-counted `BigInt`. Containers own their
elements. The [runtime](../crates/imre-runtime/src/lib.rs) and
[compiler-side contracts](../crates/imre-compiler/src/contracts.rs) define
which operations may raise and which heap references can survive a call.

The compiler specializes the whole graph before partitioning the LLVM output
into [code generation units](../crates/imre-compiler/src/llvm/units.rs).
An edit can reuse an unchanged module's native object through the
[build cache](../crates/imre-compiler/src/build_cache.rs).
The incremental compiler also retains semantic state across checks.

## Allocation policy

[Select storage from escape and ownership proofs](allocation-policy.md).
Specialization depends on observable Python behavior and verified lifetimes.
Keep the existing owning path whenever a proof is incomplete.
