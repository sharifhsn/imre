# Running the rewritten compiler

This is the first native path through the whole-program IR. Build the
compiler with Rust 1.101 on x86-64 Linux. Use Clang 18 (including its
standard headers), a system linker, GMP development headers and library,
and the Boehm collector ABI `libgc.so.1`. On Debian the latter two
packages are `libgmp-dev` and `libgc1`. Code with no managed values can
omit these dependencies. Output is a native executable linked against the
system libraries it uses. There is no interpreter or CPython extension ABI.

```sh
cargo build --profile edit --locked -p imre-compiler
imre=target/edit/imre
printf 'from sys import argv\nx = int(argv[1])\nprint(x*x)\n' > square.py
"$imre" plan square.py --dump
"$imre" run square.py -- 4294967296
"$imre" build square.py --emit-c square.c --emit-llvm square.ll -o square
./square 4294967296
"$imre" run square.py -C int-overflow=wrap64 -- 4294967296
```

The default prints 18446744073709551616. The explicitly relaxed run
prints 0. See the [integer contract](architecture.md) before changing
modes. Use `--clang PATH` or `IMRE_CLANG` to choose Clang.
`--plain-native` selects O0 and `--ubsan` adds Clang traps for undefined
behavior and out-of-range float casts. `--profile` keeps frame pointers and
line tables in the generated code. `IMRE_TIMINGS=1` reports microseconds
by stage. `IMRE_STAGES=directory` writes a functions.tsv mapping semantic
definitions to physical symbols. Optimizations can inline or eliminate a
symbol. Use the binary's own mapping and instruction addresses.

## What each command proves

* `inspect` parses a source file in ty and verifies semantic SSA even for
  unreachable functions. It reports pending constructs.
* `analyze` propagates facts, memory and effects through reachable code.
  An unresolved operation prevents a plan.
* `plan` verifies signatures, conversions, layouts and target bindings.
* `check` also expands the native implementation of every live instruction.
  It can still miss link errors and runtime failures.
* `build` and `run` additionally compile and link. For a supported program,
  compare the output, failure behavior and externally visible effects
  to an independent oracle. A successful compilation alone proves none
  of those.

## Implementation

The backend emits declarations in type dependency order, then functions
in stable program order. Function names and slot names use numeric IDs.
Strings use escaped byte literals. Calls consume already evaluated inputs
in the ordering selected by semantic binding, including keyword reordering
and saved defaults. Edge copies use a two-phase assignment so loop
rotations have parallel semantics. A single receiver can be carried as a
pointer. A nullable receiver uses a null pointer. Wider finite alternatives
carry a tag and one typed union payload. The conversion back to a concrete
alternative is checked. A failure with no local handler reports the error
and exits. Local exception handling and generator continuations still
need an executable lowering.

A Python integer can use a plain signed word, or a full-width word and
optional immutable GMP payload when the range is unknown. Results fitting
the word interval demote. Signed wrapping uses unsigned residue operations
and bit-preserving copies. The default uses checked builtins before promotion.
Division handles zero and `INT64_MIN / -1` before the machine operation.
Large shifts test the count first. True division rounds from an exact
magnitude quotient, including subnormals. Equality and ordering with a
float avoid rounding the integer first. A range cursor stops when it
crosses the endpoint, including when the next step would overflow a word.

Scanned collector storage supports recursive, shared records without
retain/release traffic. Pointer-free list buffers and word sets can use
atomic storage. Integer tables keep occupancy separate from the key.
Initialization bits guard loads from potentially absent slots. The
collector is a conservative placement for this checkpoint. It cannot
implement observable finalizer timing or weak references on its own.
The native subset must exclude these until the lifetime model handles
them. The first backend uses a single module and direct native targets.
It does not yet implement arbitrary dynamic dispatch, all container
protocols, rich exception formatting or the complete standard library.
For example, decimal input currently supports ASCII digits. Floating point
printing uses round-trip precision search and still requires broad testing
on rounding boundaries. See [status](status.md) for compatibility results.

## Verification

```sh
cargo test --locked --profile edit -p imre-ir -p imre-analysis -p imre-layout -p imre-frontend -p imre-codegen -p imre-opt
python3.14 tests/rewrite/numeric_runtime.py --clang clang --sanitize
python3.14 tests/rewrite/native.py --compiler target/edit/imre --clang clang --ubsan
```

The first Python test compares primitives directly to CPython and a
residue oracle at O0, O3 and with sanitizer traps. It compares binary64
bits, including signed zero. The second compiles programs and checks
stdout, exception category and exit status. Word-mode outputs with
deliberate overflow have their own oracle. The tests also check dynamic
dependencies with `readelf`. Historical application suites remain separate.

### Conditional reuse across iterations

The solver keeps the instruction origins of possible external effects
in a sparse table. A write into the current allocation or its product
is initialization. Other writes require an independent proof. A replay
query uses the condensation order of the bound call graph, rejecting
recursion, unknown calls, identity observations, opaque changes, I/O
and externally advanced cursors. Direct private comprehension builders
and cursors are checked against the definition inside the region.
An allocation-site match alone could refer to a previous instance.

A range loop may reuse a scalar if each other input comes back
unchanged, every path to the scalar is independent of the position and
state, and only the final ordered add or subtract reads the accumulator.
The forwarding proof checks every incoming value including nested phi
cycles. Only single-entry outer components with one latch and no early
exit qualify. The first successful step computes the contribution, and
two new header parameters carry the contribution and a first-turn flag.
Each later step still consumes the cursor and executes the original
arithmetic. Zero turns evaluate no part of the body. A propagated
exception can still stop the first computation. The proof assumes a
single-threaded program with no asynchronous changes to Python state.
Local exceptional continuations and suspension disqualify the region.

The recovery compiler's `reductions/repeated.rs` guarded a prefix in
the source statement tree. The rewrite uses semantic dependencies and
effect origins before choosing representations. The same replay query
can be used by other transformations that preserve the first execution.
It is insufficient to justify speculative evaluation or sharing a fresh
object with observable identity.

### Builtin names and iterable consumers

Private module names resolve against a builtin only when their SSA
binding is unbound. Shared global reads take an optional outer operand
and select it on absence. Neither operation inserts a dictionary entry.
A deletion checks the actual binding. Imports and field reads keep
their own missing-name rules. Builtins are resolved from the same
catalog for direct references and `from builtins import ...`. Function
locals never consult this fallback. A polymorphic call keeps separate
result facts for native targets, with explicit TypeError arms for
provably non-callable alternatives. Mutable replacement of the builtins
namespace and general Python descriptor dispatch remain unsupported.

A resolved iterable consumer expands after evaluating its inputs and
before physical planning in both native modes. The continuation
parameter reuses the call's SSA identity. Processing a block in reverse
order preserves nested expressions without renumbering other calls.
Integer `sum` uses ordinary addition and the same policy as an explicit
loop. `any` and `all` stop at the first decisive item, leaving aliases of
the cursor at the correct position. Expansion requires one stable target
and no local exception handler. Each rewritten revision is verified and
solved again before use.

### Binary64 summation

The same expansion handles homogeneous floating-point sequences and
numeric inputs with a floating-point start. Following the
[CPython 3.14.5 implementation](https://github.com/python/cpython/blob/v3.14.5/Python/bltinmodule.c),
the IR carries high and residual components on loop edges. Magnitude
selects the order of the error calculation. An integer start is returned
unchanged if empty. Otherwise the first mixed addition precedes the
compensated loop. If the initial integer exceeds the signed word range,
the result is the ordinary ordered high part.

[PR 100426](https://github.com/python/cpython/pull/100426) explains why
only nonzero finite residuals can be added at the end. Adding a zero
could change the sign, and adding NaN could spoil an infinite result.
[PR 122236](https://github.com/python/cpython/pull/122236) documents
checked conversion of integer items during the float phase, including
overflow. Differential tests cover both cases, a boolean start, a
wide start, an exhausted iterator and partial cancellation. An explicit
wrap oracle distinguishes conversion of a wrapped zero from a Python
OverflowError. A mixed integer and float sequence starting in integer
mode and complex summation are still outside this expansion.

Invalid argument counts and keywords share the same binding checks
before and after specialization. Their TypeError occurs after evaluating
the operands. The native integration run at `debbf31be` passed 177
single-file and 22 package cases with UBSan. The floating expansion
passed a separate 17-case differential run and 102 scoped Rust tests.
