# Tracing Python to native code in Imre

`imre explain program.py` follows the ordinary fixed, whole-program compiler and writes a JSON report to stdout. The first typed intermediate representation (TIR) covers exact integer addition, subtraction and multiplication on the fixed binary-expression path. A normal build uses the same representation decision. Explaining additionally records its inputs and outputs.

## Compiler and runtime

```mermaid
flowchart TD
    py[Python] --> ast[Ruff AST]
    ast --> ty[ty semantic queries]
    ast --> checked[Imre checked IR]
    ty -->|operand facts| checked
    checked --> passes[Specialization and range analysis]
    passes --> tir[TIR integer operations]
    tir --> llvm[LLVM IR]
    tir --> cl[Cranelift IR]
    llvm --> lo[LLVM object]
    cl --> co[Cranelift object]
    lo --> link[Host linker]
    co --> link
    rt[Imre runtime archive] --> link
    link --> exe[Native executable]
```

The diagram follows the fixed integer path. At each eligible binary expression, both backends call `IntegerTir::at` with the expression and the range analysis of that same specialized module. The decision is made on demand. Imre still lowers most operations directly from its checked IR. The compiler never imports an executable IR from ty.

A useful split for future work would put source-level facts such as name binding, narrowing and exact builtin identity in ty where they generalize across tools. Keep storage, ownership, overflow and runtime calls in Imre. Extract a separate TIR crate when a consumer can verify a function from its typed blocks, effects and ABI requirements without borrowing Imre’s AST or range tables. The current JSON is an observation of compilation with opaque nodes. It cannot yet serve as input to a separate compiler.

## Cranelift

The experimental `cranelift` Cargo feature adds a host AOT backend. LLVM remains the default. Cranelift builds SSA blocks, verifies each function and emits a position-independent object. The existing Clang driver passes that object and Imre’s runtime archive to the host linker. No LLVM module is emitted for the Python program on this path. There is no JIT.

Save this as `example.py`.

```python
def sum_squares(n: int) -> int:
    total = 0
    for i in range(n):
        total += i * i
    return total

print(sum_squares(10))
```

```sh
cargo build --locked -p imre-compiler -p imre-runtime --features cranelift
target/debug/imre build example.py --target cranelift --emit-clif example.clif -o squares
./squares
target/debug/imre explain example.py --target cranelift > cranelift.json
python3 tools/tir/show.py cranelift.json example.py 4
```

Use `-C link-arg=-fuse-ld=lld` or `-C link-arg=-fuse-ld=bfd` on Linux. Level 0 disables Cranelift optimizations. Levels 1 through 3 select speed optimization. The backend bypasses the LLVM build cache. It supports fixed integer locals, direct calls, final integer and unit returns, arithmetic, integer comparisons in branches, range loops with a nonzero small literal step, and single integer prints. Unsupported forms such as strings, recursive calls, general exception handlers and arbitrary object dispatch fail compilation. ThinLTO, address sanitizers and cross compilation are outside this path.

In `imre.tir/1`, `backend` selects the trace format. Cranelift reports contain `clif` for the complete pre-optimization function text and a symbol key. Each traced emission records a function, SSA inputs, result, and CLIF instructions at construction time. Finalization can resolve SSA aliases. The native attribution and symbolic loop tools below are LLVM-specific. Regenerate traces made before the TIR rename.

## Runtime observations

A small integer is encoded as `2*x + 1`. For multiplication, Cranelift clears the tag on one operand and shifts the other right by one. Signed overflow of `2*x*y` is exactly the condition that the product of two small values exceeds the payload. A heap operand or overflow selects `imre_int_binary`. Otherwise the generated code tags the answer itself. Separately, the program uses runtime services for initialization, signal checks, I/O and heap ownership.

`tools/tir/backends.py` uses the Linux linker's `--wrap` to count arithmetic calls from generated code. It compares stdout with CPython and retains the commands, CLIF and counts. These counts measure one arithmetic helper. The test also rejects a call to the slow interrupt handler during an uninterrupted run. The same program can contain a guard without ever taking its slow branch.

```sh
python3 tools/tir/backends.py target/debug/imre target/debug/libimre_runtime.a target/backend-check --python python3.14
```

On Linux x86-64, the two executables for `sum_squares(10)` printed `285` and made zero calls to `imre_int_binary`. At level 3 both called the integer print helper once and checked for pending errors twice. Cranelift used two runtime integer comparisons for the range guard. LLVM made zero calls to that comparison helper for this input. Both poll the interrupt flag and enter the runtime when needed. Sending SIGINT to the long-loop fixture produced `KeyboardInterrupt` from both, with a source traceback only on LLVM. A second fixture squaring `2**31 - 1`, `2**31` and `2**100` made two multiplication fallback calls per executable. No speed comparison follows from those counts.

## Follow one multiplication

Consider the statement `total += i * i` inside `for i in range(n)`.

1. **Source and semantic facts.** Ruff supplies the binary expression and its byte range. Imre records its file, line, text, and the results of ty scalar queries on the two original operands. Each query can return unknown. The frontend independently checks that these operands and their result have Imre's integer type. The source operation receives an ID within this compilation.
2. **Checked IR.** In the captured function, the loop variable is local slot 2. Both operands of the multiply read that slot. The add reads the accumulator from slot 1. The JSON contains projections of function bodies, including assignments, ranges, comparisons and returns. Unsupported parts of a projection are explicitly opaque.
3. **Specialization.** The range pass captures the stop once. It creates a fast loop for a stop between 0 and `2**62 - 2` inclusive and a general loop otherwise. Both multiplications retain the original source ID. The pass ledger goes from one occurrence to two. Facts are recomputed for each descendant at its evaluation point.
4. **TIR.** The integer payload spans `-2**62` through `2**62 - 1`. A source type of `int` alone gives no bound on the product. The fast loop knows its counter is small, but its largest possible square is too large. Both descendants therefore select guarded multiplication. In a second program with a literal `range(10)`, the operands are in 0…9 and their product in 0…81; the multiply selects immediate arithmetic and emits `mul nsw`. The accumulation still uses a guard.
5. **LLVM.** Each TIR emission records both input SSA operands, its result, the facts used, and the LLVM instructions emitted. An adjacent comment in the explained LLVM module ties the emission ID to that occurrence. For the guarded multiplication the helper tries tagged arithmetic and promotes to the runtime for a heap input or overflow.
6. **Machine code.** The native evidence tool gives each LLVM instruction a diagnostic location, compiles that module and the plain module at the same optimization level, and compares their disassembled code bytes and relocations. Only if they agree does it use DWARF locations and inline frames to attribute instructions. In the captured constant-call program the first multiply reaches `imul %r13,%rax` at object-section offset `0x7d`. Its sibling has no surviving attribution. The ordinary executable prints `285`.

This last association identifies a linked chain of evidence. Optimization can inline, combine, move or eliminate operations. An empty mapping is meaningful, and an object offset is specific to that build.

## Inspect a build

From the repository root on Aster:

```sh
cargo build --locked --offline -p imre-compiler -p imre-runtime
target/debug/imre explain example.py > report.json
python3 tools/tir/native.py report.json native-evidence > machine.json
python3 tools/tir/show.py report.json example.py 4 --machine machine.json
```

The native output directory must be new. The reporting tool checks the LLVM digest before joining native evidence. The LLVM report contains the following fields.

| Field | Meaning |
|---|---|
| `sources` | Compile-local origin IDs, source byte ranges, exact text, checked local reads and ty scalar-query answers |
| `checked_ir_snapshots` | Distinct consecutive snapshots of the supported projection of source-bearing functions |
| `passes` | Pass names, snapshot references and occurrence counts for each origin |
| `emissions` | TIR operation and representation, operand and result intervals, SSA inputs/result, emitted LLVM |
| `llvm_ir` | Complete whole-program LLVM, including the emission markers |

Origin IDs track descent. A descendant may have different facts; a source expression may have zero, one or several emitted descendants. Synthetic arithmetic can have no source ID. Earlier idiom-specific lowerings and alternate backends can bypass this first TIR. An absent entry cannot establish what happened there.

## What the validators establish

- **Straight-line functions.** The function validator independently parses the original Python, reads the checked IR snapshots, checks source ranges and TIR records, and symbolically interprets the emitted LLVM function. Z3 checks whether any exact builtin integer operands could produce different intermediate values or a different return. It also checks the arithmetic helpers' tagged fast-path formulas and their signed overflow boundaries. This assumes the runtime ABI, correct arbitrary-precision fallback arithmetic, valid live handles, and normal completion.
- **Bounded arithmetic.** A separate validator checks the emitted immediate arithmetic and its no-wrap obligations for every value in the recorded operand intervals. Its theorem is conditional on those intervals holding when the operation executes.
- **Range specialization.** The reduction validator compares a supported Python `range(n)` reduction with its checked IR before and after specialization. It checks initialization, the loop domain, one iteration's accumulator update under each guard and the return. Equality follows by induction on iteration count under builtin range and checked loop semantics. The checked-IR theorem ends at this boundary. A separate verifier now consumes the emitted LLVM control-flow graph for the sum-of-squares reduction.
- **Emitted LLVM loop.** `llvm_loop.py` verifies the actual module with LLVM, identifies both loop headers and symbolically executes paths from entry to a header, from a header back to itself, and from a header to the function return. At a header, the stop equals the Python argument, the stride is one, and cursor and accumulator equal their Python counterparts. The raw word-comparison paths must prove their operands are immediates. The bounded cursor addition must prove its result fits. The general branch may use the bigint comparison and arithmetic ABI. Z3 checks guard selection, initialization, continuation, update, decreasing rank and return. Testing an individual trip count is unnecessary for this theorem. The result concerns the emitted pre-optimization function under exact canonical integers, valid lifetimes, builtin range, successful allocation and uninterrupted execution.
- **Optimized LLVM for the example.** Clang inlines the call with `n = 10` into `main`. The replay follows actual blocks, selects phi inputs by predecessor, checks overflow flags and no-wrap promises, and records cursor and sum at every header visit. It must reach the print helper with tagged word 571 (Python integer 285) and a successful return. This is an exhaustive normal-path replay for this input. It does not extend the all-input theorem through LLVM optimizations.
- **Native execution.** Separate CPython and native processes exercise zero, negatives, tagged boundaries and integers larger than 64 bits. Negative tests deliberately reverse subtraction, widen a no-wrap interval and change a loop bound. Each altered claim must be rejected.

```sh
python3 tools/tir/prove.py function report.json example.py polynomial fn_0
python3 tools/tir/prove.py immediates bounded-report.json
python3 tools/tir/llvm_loop.py squares-report.json squares.py sum_squares fn_0 \
  --smt-dir loop-obligations --optimized-llvm optimized.ll > loop-proof.json
python3 tools/tir/show.py squares-report.json squares.py 4 --loop-proof loop-proof.json --machine machine.json
python3 tools/tir/acceptance.py target/debug/imre target/debug/libimre_runtime.a target/tir-acceptance --python /path/to/python3.14
```

The proof tools use libz3 and LLVM 19. Native attribution also uses Clang 19 and GNU binutils on Linux x86-64. The acceptance run extracts the installed CPython `operator.py` fallback definitions of `add`, `sub` and `mul` unchanged and compiles them as an imported module specialized to integers. It records the original file digest. Other Python operand types, CPython's optional C accelerator and whole-module compatibility are outside this result.

## Reading the loop proof

For the captured `fn_0`, the two induction cutpoints are:

| LLVM header | Cursor | Stop | Stride | Accumulator |
|---|---|---|---|---|
| `b2`, fast | `%local7` | `%local8` | `%local9` | `%local1` |
| `b16`, general | `%local3` | `%local4` | `%local5` | `%local1` |

Entry must establish `i = 0`, `acc = 0`, `stop = n` and `stride = 1`. On each feasible backedge, the validator compares the **actual LLVM stores** with `i′ = i + 1` and `acc′ = acc + i*i`, using the update independently recovered from the Python AST. It proves `max(n,0) - i` decreases to zero. Every feasible return must occur at exhaustion and deliver the live accumulator. This covers an empty range, a negative heap integer, promotion of the sum, and the generic positive-bigint path given sufficient resources.

Use the proof JSON's `lineage` records to see the original byte spans' operations in each physical loop. Use `show.py` with the matching native report for object-file offsets. A backend may optimize away a clone. The validator deliberately rejects LLVM instructions or CFG shapes outside its model. LLVM verification alone would accept the negative tests, including an inclusive stop, a wrong bigint comparison and a poisoned no-wrap assumption.

## Boundaries still to build

| Boundary | Representation it should expose | First acceptance condition |
|---|---|---|
| Python semantics → checked operations | Ordered binding, calls, effects and exception edges, with source and callee identities | Explain evaluation order and which side effects survive an exception in an unchanged stdlib caller |
| Checked control flow → native control flow | Explicit blocks, predicates, joins and loop-carried values; fact derivations on each incoming edge | Extend the validated integer range loop to nested loops, abrupt exits, and iterator protocols |
| Native values → runtime ABI | Representation tags, ownership, aliasing, cleanup and helper pre/postconditions | Validate one mutating stdlib path, including its failure behavior and partial state |
| Specialized IR → target instructions | Origins for fused, cloned, eliminated and backend-specific operations; explicit reasons for missing mappings | Explain all surviving operations of a selected stdlib function or identify the first unmodeled boundary |

These are separate obligations. Passing CPython tests gives runtime evidence. A proof that a no-wrap multiply is safe does not establish the caller's range analysis, and DWARF attribution does not establish LLVM or x86 correctness.
