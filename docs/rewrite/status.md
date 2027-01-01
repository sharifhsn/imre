# Rewrite status

The [goals](../compiler_goals.md), [recovery instructions](audit.md),
[design](architecture.md) and [reference measurements](../../benchmarks/rewrite/README.md)
are independent of the current build state. The reference implementation
is available only from the tagged history.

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
