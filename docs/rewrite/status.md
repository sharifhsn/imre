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
