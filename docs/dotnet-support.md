# Experimental .NET support ledger

This ledger describes the local .NET fork against native Imre
`c5e6864ecae47d18ca3159eaf44efbc90569741b` and CPython 3.14.5. The
managed package uses cilly `b05b4e2` and was exercised on Linux x86-64
with .NET 10.0.15. Record new observations and changes here with the exact
workload or probe, the compared engines and versions, and the observed
result. Keep build rejections, managed runtime differences, shared Imre
frontend restrictions, and untested behavior distinct.

## Where the backend plugs in

Ruff produces Python syntax trees. Imre resolves imports and layouts,
uses ty for semantic queries, and lowers to its own checked IR. The native
backend uses that IR to emit LLVM IR and links a native executable with
Imre’s Rust runtime. The experimental backend takes the fixed checked
graph from the same front end, translates it to cilly IR, and uses cilly’s
verifier and PE writer to emit a managed assembly. Its runtime services
come from `Imre.Managed.dll`.
[Imre compiler design](design.md) · [Checked lowering](../crates/imre-compiler/src/lib.rs#L1240) · [Managed entry](../crates/imre-compiler/src/managed_graph.rs#L19)

## Design assumptions to review

| Area | Current design | What to keep or change |
| --- | --- | --- |
| Checked graph and binding | The managed adapter accepts Imre’s fixed graph, predeclares methods, and uses checked slot and field metadata. It evaluates arguments in source order before arranging them in formal parameter order. | Keep the shared checking boundary and evaluation order. Give rejected graph shapes and argument binding patterns source-located diagnostics. Audit closure and dynamic call shapes separately. [Python evaluation order](https://docs.python.org/3.14/reference/expressions.html#evaluation-order) |
| Value representation | Methods and locals mostly carry `object`. The runtime uses boxed `BigInteger` and `bool`, strings, and `null` for `None`. It distinguishes a `Failure` object from an exception object held as an ordinary value. | Keep arbitrary-precision semantics and the distinction between falsehood, absence and failure. Treat boxing as a prototype ABI. Profile before choosing typed scalar slots or optimizing hot operations. [Python data model](https://docs.python.org/3.14/reference/datamodel.html) · [.NET boxing](https://learn.microsoft.com/en-us/dotnet/csharp/programming-guide/types/boxing-and-unboxing) |
| Numeric operations and conversion | Signed floor division adjusts .NET’s truncating quotient. The runtime uses `BigInteger.TryParse` for the general string-to-int conversion. Telemetry independently validates an ASCII decimal protocol. | Keep the floor-division and remainder rule. Define Python decimal conversion around the documented signs, separators, Unicode decimal digits and configured length limit. Verify formatting and error behavior separately. [Python `int`](https://docs.python.org/3.14/library/functions.html#int) · [Conversion limits](https://docs.python.org/3.14/library/stdtypes.html#integer-string-conversion-length-limitation) · [.NET parser](https://learn.microsoft.com/en-us/dotnet/api/system.numerics.biginteger.tryparse?view=net-10.0) |
| Records, lists and strings | Records store a class name and dictionary of fields. Lists use managed lists, and covered string helpers enumerate Unicode scalar values. Truth and equality dispatch through runtime helpers for their supported values. | Retain the field layout only as an internal representation. Expand observable equality, identity, aliasing and text semantics with separate probes. A Unicode helper existing in C# is weaker evidence than a checked IR operation reaching it. [Python data model](https://docs.python.org/3.14/reference/datamodel.html) · [.NET Rune](https://learn.microsoft.com/en-us/dotnet/api/system.text.rune?view=net-10.0) |
| Iteration and cleanup | The adapter emits the checked loop forms and short-circuit branches needed by telemetry and Luhn. The telemetry code explicitly exhausts strict zip before running a query. | Preserve when the mismatch is raised and which inputs have already been consumed. Add independent coverage before claiming general iterator, generator, mutation or context-manager behavior. [PEP 618](https://peps.python.org/pep-0618/) |
| Exceptions | The runtime returns `Failure` and the emitted flow selects handlers and cleanup blocks. Current handler matching checks category names and a small set of special cases. | Keep explicit failure flow while it serves the fixed graph. Use a checked exception hierarchy rather than name shortcuts, including the distinction between `Exception` and `BaseException`. Record implicit context, explicit cause, suppression and finally behavior separately. Changing the implementation to CLR exception regions is a separate design decision. [Python exception hierarchy and context](https://docs.python.org/3.14/library/exceptions.html) |
| Streams and process boundary | The helper exposes `argv`, UTF-8 text and byte I/O, and maps selected .NET errors. An emitted CLR entry point initializes arguments, runs the module and maps unhandled failures to an exit code. | Keep the standalone process boundary. Specify supported codecs, error policies, newline behavior, I/O ownership and platform differences as coverage grows. [Python text I/O](https://docs.python.org/3.14/library/io.html#io.TextIOWrapper) |

## Compatibility ledger

| Status | Scope | Observation |
| --- | --- | --- |
| Matched | Packaged telemetry CLI | Native Imre, CPython and .NET agreed on all four modes across 258 cases plus Linux `/dev/full`. Checks include status, stdout, stderr, report bytes and filesystem effects. The workload covers alignment after an early breach, strict zip, invalid UTF-8 and wide integer results. [Package verification](dotnet.md) |
| Matched in earlier adapter trial | In-memory telemetry and Luhn | C# matched CPython on 28 in-memory calls, including empty input, negative timestamps and wide values. The Luhn trial passed ten upstream tests, five doctests and 1,064 file-protocol cases on that run’s CPython 3.13.5. These were trial probes. The current packaged acceptance run covers telemetry. |
| Matched in small probe | Signed `//` and `%` | All three engines agreed on `(-7, 3)` and `(7, -3)`, including the signs of each remainder. |
| Managed runtime difference | General decimal conversion | CPython and native Imre accept `int("1_000")` and `int("１２３")`. Managed Imre raised `ValueError` for both. Plain `123` matched. Telemetry deliberately rejects both extended token forms before invoking conversion. |
| Managed runtime difference | Exception subclasses | For `a // b` with `b = 0` inside `try/except ArithmeticError`, CPython and native Imre printed `caught`. .NET emitted an uncaught `ZeroDivisionError`. Telemetry’s tested handlers use supported categories. |
| Managed lowering rejected | Unicode indexing via `text[0]` | With `text = sys.argv[1]` and input `😀x`, CPython and native Imre printed `2` and `😀` for `len(text)` and `text[0]`. The managed build refused an unsupported builtin in the combined probe. This does not establish a standalone `len` failure. |
| Managed lowering rejected | Floating-point expressions | The packaging probe rejected `print(1.5)` and left no output directory. CPython accepts it. The managed result makes no claim about other floating-point forms. |
| Shared Imre frontend restriction | Comparing booleans and integers | With `True == int(sys.argv[1])`, CPython returns `True` for input `1`. Both Imre targets rejected the checked comparison with `expected bool, got int`. |
| Managed interop difference | Direct C# references to packaged Python methods | C# reflection can invoke exported Python methods. A normal C# project referencing the assembly rejects calls at compile time with CS0012. Both tested packages reference `System.Runtime, Version=0.0.0.0` with a null public key token. |
| Outside current managed scope or unverified | General Python and native Imre coverage | General dynamic imports and native extension interop are outside this fixed-graph target. General object protocols, container and iterator edge cases, Python frame and traceback fidelity, typed C# record interop, and hosts beyond the demonstrated Linux x86-64 run lack parity evidence. |

## Native reference points for managed runtime work

The native LLVM emitter calls `imre_int_parse` for the ordinary decimal
string conversion. Imre’s Rust runtime first tries short ASCII integers. For
the general path it trims the input, normalizes non-ASCII decimal digits,
validates sign and underscore placement, checks the configured digit limit,
and parses the result into Imre’s arbitrary-precision integer representation.
That code and its tests provide the reference for replacing the managed
runtime’s narrower `BigInteger.TryParse` behavior.
[LLVM emission](../crates/imre-compiler/src/llvm.rs#L7394) · [Native parser](../crates/imre-runtime/src/lib.rs#L1815)

Python’s `ZeroDivisionError` derives from `ArithmeticError`. .NET has the
analogous `DivideByZeroException : ArithmeticException`. A C# probe confirmed
that a native CLR catch for `ArithmeticException` catches
`BigInteger.Divide(1, 0)`. Imre's managed backend currently returns
a `Failure` value with the Python exception category, so its explicit
dispatcher must perform the Python subclass matching. The native compiler
and runtime share the existing `Kind::matches` rules. Reuse those as the
reference for the managed dispatcher.
[Imre exception matching](../crates/imre-ast/src/exceptions.rs#L168) ·
[Python exceptions](https://docs.python.org/3.14/library/exceptions.html#ZeroDivisionError) ·
[.NET DivideByZeroException](https://learn.microsoft.com/en-us/dotnet/api/system.dividebyzeroexception?view=net-10.0)

## Packaged telemetry benchmark

Imre’s native benchmark suite includes inventory reconciliation, Base45,
Luhn, telemetry and offline conformance workloads. The telemetry comparison
below uses the original sample and the upstream suite’s mixed trace with
4,096 aligned pairs and 81 complete reports per process. Both inputs are
read once per process. Every timed run used the same source program and
checked stdout, stderr, status and report bytes against the upstream oracle.
[Original suite](../benchmarks/runtime-suite.md)

| Report workload | CPython | Native Imre | Packaged .NET |
| --- | ---: | ---: | ---: |
| Five pairs, one report | 14.93 ms | 3.07 ms | 50.35 ms |
| 4,096 pairs, 81 reports | 86.05 ms | 30.65 ms | 644.66 ms |

These are medians of 12 process runs per engine after two warmup rounds on
logical CPU 0 of a Ryzen 5 5600X on Linux x86-64. Engine order rotates
through all six permutations. Each invocation starts a new process on a
warm filesystem cache. The timer includes startup, I/O and execution. Native
Imre used Clang 19.1.7 at `-O2`. On the larger workload the managed package
took 7.5 times as long as CPython and 21 times as long as native Imre.
Treat startup, per-operation calls and boxing, and field lookups as profiling
questions. This measurement does not isolate their costs.

These are the first packaged-build measurements. For the current numbers,
see [Results after the optimization passes](#results-after-the-optimization-passes).

Use the managed and native build commands in [the target guide](dotnet.md),
then run on Linux:

```console
python3.14 -B benchmarks/telemetry_dotnet_benchmark.py target/telemetry/telemetry.dll --native target/native-telemetry --output target/telemetry-dotnet-benchmark.json
```

The script records the engine versions, artifact hashes and individual
times. The local run is in `target/verification/telemetry-dotnet-benchmark.json`.

### Performance iterations

To test one change, build each revision into its own bundle and alternate the
two managed commands on one CPU. Use the same upstream workloads and keep the
full telemetry differential green before accepting the result.

```console
python3.14 -B benchmarks/telemetry_dotnet_benchmark.py target/after/telemetry.dll --baseline target/before/telemetry.dll --output target/telemetry-ab.json
```

The first iteration removes generated failure tests around arithmetic,
unary operations and comparisons whose helpers return ordinary values.
Division, modulo and operations that return `Failure` keep their tests.
The full 258-case comparison plus `/dev/full` passed. In two alternating
runs on the mixed report, medians moved from 673.17 to 658.42 ms and from
672.95 to 647.53 ms (2.2% and 3.8% lower). The ranges overlapped. A separate
three-engine check measured 631.58 ms for the new package and 86.33 ms
for CPython.

### Profile of the registry-backed build

A fresh three-engine run on CPU 0 measured 622.44 ms for the managed mixed
report and 86.24 ms for CPython. The sample medians were 48.35 ms and
14.74 ms. The benchmark includes process startup and checks the complete
output against the existing oracle.

Three .NET EventPipe thread-sampling traces put the generated summary
method on 69–74% of sampled stacks by inclusive weight. The indexed
sequence helper and BigInteger parsing appeared on about 22% and 20–27%
respectively. The JIT disassembly shows calls that parse string constants
inside the generated summary code. These inclusive weights can overlap.
Sampled stacks also frequently stopped at CLR GC polling. A separate
startup-hook probe measured about 349 MiB allocated and 8–11 ms of GC pause
time per mixed-report process over three runs. The sampled polling weight
does not measure GC pause time.

In a separate EventPipe allocation trace, boxed BigInteger and Boolean
values accounted for 1,975 and 1,073 of the 3,437 allocation ticks.
Allocation ticks sample an interval and identify the type at its boundary.
The first profile-driven change uses shared boxed booleans for managed
runtime operations that return an object. The generated app DLL and
runtime configuration are byte-identical to the registry-backed baseline.
The follow-up allocation trace recorded zero Boolean ticks, and the
startup-hook measurement fell from about 349 to 238 MiB allocated per
process. GC pause times overlapped.

Two 12-pair alternating runs on CPU 0 moved mixed-report medians from
613.69 to 599.89 ms and from 636.51 to 617.71 ms. The ranges overlapped,
and the candidate was faster in 20 of 24 pairs. Sample medians were 47.95
versus 47.95 ms and 48.57 versus 48.67 ms. A separate run measured the
candidate at 606.54 ms versus CPython at 85.18 ms on the mixed report.
The 258-case differential and the Linux `/dev/full` check passed.

The next iteration emits each distinct integer literal into a readonly
static field initialized by the CLR. It reuses the existing Cilly type
initializer and preserves the arbitrary-precision parser for both large and
small constants. Python's runtime string-to-integer conversion uses the same
path as before.

Compared with the boxed-boolean package, mixed-report medians moved from
607.59 to 279.02 ms and from 634.47 to 283.13 ms. The candidate won 23 of 24
pairs. Sample medians moved from 50.85 to 49.11 ms and from 48.92 to
49.04 ms. A separate comparison measured 295.81 ms for the candidate,
89.40 ms for CPython and 32.39 ms for native Imre on the mixed report.
All 258 differential cases and `/dev/full` passed. A separate probe
matched CPython on duplicate and signed literals wider than 64 bits, both
through the .NET process entry point and through a C# reflection caller
that called the exported methods without running the entry point.

The allocation trace dropped from about 239 to 181 MiB of sampled
allocation intervals. The largest remaining sampled source was boxing
sequence lengths. The checked index helper calls the boxed length helper
even though the underlying CLR count is an `int`.

Keeping that count unboxed during indexing moved mixed-report medians from
276.06 to 248.13 ms and from 276.53 to 245.29 ms in two alternating runs.
The candidate won 23 of 24 pairs. Sample medians stayed around 48–49 ms.
In the separate comparison, the full workload ran in 249.79 ms versus
85.99 ms for CPython. All 258 differential cases and `/dev/full` passed.
The runtime probe also covered negative and arbitrary-precision indices
and a string containing a supplementary Unicode character. The allocation
trace moved from about 181 to 139 MiB of sampled allocation intervals.


Enabling Imre's existing tuple scalarization for the managed graph removes
private tuple allocations where only the components are used. Mixed-report
medians moved from 249.15 to 207.58 ms and from 247.91 to 204.89 ms. The
candidate won 22 of 24 pairs. Sample medians changed by less than 0.3 ms.
A separate run measured 215.30 ms versus 89.22 ms for CPython. All 258
differential cases and `/dev/full` passed again.


Running Cilly's existing optimizer with its deterministic default fuel
before export verification shaved 512 bytes from the generated DLL.
Mixed-report medians moved from 201.66 to 193.96 ms and from 212.84 to
200.01 ms. Sample medians stayed within 0.4 ms. All 258 differential
cases and `/dev/full` passed.

Two runtime-only packaging experiments passed parity. Disabling tiered
PGO slowed the mixed report from 205.82 to 233.86 ms. Disabling tiered
compilation sped up the mixed report from 207.69 to 173.08 ms, but the
sample slowed from 46.19 to 63.98 ms. The package keeps the CLR defaults.


Scalars of checked Python type `int` now use CLR `BigInteger` locals and
value-type operators within a managed method. Parameters and results still
cross the public method boundary as objects. Fallible division and modulo
keep their existing failure and exception behavior. Mixed-report medians
moved from 196.57 to 178.02 ms and from 197.78 to 181.68 ms. The sample
medians moved from 49.17 to 49.41 ms and from 51.43 to 52.49 ms.
All 258 differential cases and `/dev/full` passed. A separate CPython
comparison covered multiplication beyond 128 bits, signed floor division
and remainder, and a caught zero divisor.


A single scan now splits whitespace without initializing a character table
or using a regular expression. An exhaustive .NET probe matched the prior
splitter for all UTF-16 code units and for empty and whitespace-only inputs.
The normal Imre build reproduced the measured package byte for byte. Mixed-
report medians moved from 181.18 to 171.67 ms and from 182.31 to 176.14 ms.
Sample medians moved from 49.69 to 45.32 ms and from 49.50 to 45.80 ms.
All 258 differential cases and `/dev/full` passed.


Passing indexes to checked lookup as `BigInteger` values removes boxing at
that runtime boundary. Mixed-report medians moved from 173.17 to 165.31 ms
and from 167.16 to 160.60 ms. Sample medians were 45.69 versus 45.97 ms
and 44.14 versus 42.88 ms. The separate comparison measured 162.13 ms
versus 88.94 ms for CPython. All 258 differential cases and `/dev/full`
passed.

A separate Linux x64 ReadyToRun trial using Crossgen2 10.0.15 precompiled
both DLLs from the whitespace-split bundle. The sample improved from
45.77 to 36.90 ms and from 46.84 to 37.41 ms. The mixed report regressed
from 170.84 to 192.86 ms and from 170.24 to 183.81 ms. Parity passed, and
the default IL packaging stays in use.


Composite ReadyToRun, with both DLLs in one version bubble, kept the
startup gain at about 9 ms while the mixed-report medians stayed within
0.6 ms of the IL baseline. Parity passed. It adds a platform-specific
component and does not replace the default package.

Keeping UTF-8 iteration results unboxed removes a per-byte allocation
during input validation. The mixed-report medians moved from 159.46 to
154.67 ms and from 166.50 to 165.20 ms. The candidate won 20 of 24 pairs.
Sample medians stayed within 0.1 ms. The 258-case and `/dev/full` checks
passed, and a focused CPython probe matched empty input, NUL and
supplementary Unicode characters.


### NativeAOT result

`--target dotnet-aot` publishes the same verified managed image with the
.NET 10 SDK's NativeAOT compiler and adds the resulting executable to the
bundle. The managed files produced by both target modes compared
byte-for-byte equal. On Linux x86-64, the executable was about 2.5 MiB
and passed the full differential as a standalone copied file.

| CLI package comparison | CPython 3.14.5 | Native Imre | .NET NativeAOT |
| --- | ---: | ---: | ---: |
| Full workload, run 1 | 86.66 ms | 31.20 ms | 72.87 ms |
| Full workload, run 2 | 86.56 ms | 31.31 ms | 72.69 ms |
| Sample, run 1 | 14.97 ms | 3.01 ms | 5.54 ms |
| Sample, run 2 | 14.36 ms | 2.98 ms | 5.58 ms |

Each row uses 12 process samples on CPU 0. On the full workload, both
NativeAOT sample ranges were below the corresponding CPython ranges.
The direct paired comparison moved from 162.57 ms for portable IL
to 76.33 ms for NativeAOT. The sample moved from 45.07 to 5.23 ms.
Both modes passed all 258 differential cases and `/dev/full`.
See the [target guide](dotnet.md) for build, benchmark and parity commands.


### Portable JIT performance

The portable performance comparison launches a fresh process with
`dotnet telemetry.dll` on every sample. NativeAOT and native Imre are
tracked separately. On this host NativeAOT took about 73 ms and native
Imre took about 31 ms on the same full workload.

Replacing the line-splitting regular expression with a single scan
moved portable mixed-report medians from 149.48 to 145.11 ms and from
151.17 to 144.96 ms. Sample medians moved from 45.50 to 39.73 ms and
from 43.72 to 38.03 ms. Both runs used the original paired harness.
All 258 differential cases and `/dev/full` passed. A focused comparison
matched the previous implementation on every UTF-16 code unit and on
CRLF boundaries.


The managed backend now uses the fixed IR's in-bounds guarantee for
`SequenceGetInBounds`. General indexing retains the Python bounds and
failure checks. Mixed-report medians moved from 152.78 to 137.80 ms and
from 150.68 to 139.54 ms. The separate comparison measured 137.06 ms
with the portable JIT, 86.06 ms with CPython and 31.35 ms with native
Imre. The portable sample measured 39.59 ms. All 258 differential cases
and `/dev/full` passed.


A diagnostic varied only the report count on the same 4,096-pair input.
Across nine timed fresh processes per engine and count, one report took
84.05 ms in the portable JIT and 22.49 ms in CPython. At 81 reports the
medians were 136.71 and 84.97 ms. At 810 they were 465.90 and 652.57 ms.
This points to startup, input loading, and JIT warm-up as the larger
gap on the standard 81-report run.


Phase markers in an instrumented portable build put process launch to managed
entry at 18.5 ms, the two file loads at 27.2 and 18.9 ms, and the full query
at 59.3 ms (nine fresh processes on CPU 0). These are diagnostic timings.
The uninstrumented CLR trace attributed 26.6 thread-ms to completed JIT
events, including 7.0 ms for tiered compilation of the summary method.

ASCII suffix slices with the default stride now slice the managed string
directly. The Unicode path retains rune-based slicing. The mixed-report
paired medians moved from 134.99 to 132.83 ms and from 131.70 to 127.90 ms.
Sample medians stayed within 0.8 ms. All 258 differential cases and
`/dev/full` passed.


Lowering checked conditions directly to branches preserves short-circuiting
and skips boxed booleans in branch-only integer comparisons. Paired
mixed-report medians moved from 128.08 to 122.98 ms and from 135.54 to
127.21 ms. Sample medians stayed within 0.2 ms. All 258 differential cases
and `/dev/full` passed, along with a probe for short-circuit division,
loop conditions, and a comparison beyond 64 bits.


An invariant-culture Int32 parse now handles short decimal values before
the existing arbitrary-precision parse. A direct probe matched the prior
parser at integer boundaries and on strings containing every UTF-16 code
unit. The larger workload's paired medians moved from 124.42 to 119.19 ms
and from 129.45 to 122.50 ms. Sample medians moved by less than 0.6 ms.
All 258 differential cases and `/dev/full` passed.


Imre's range analysis now selects CLR Int64 locals and arithmetic where it
proves the values fit. Wide values still use BigInteger, including at the
boxed method boundaries. The mixed-report paired medians moved from 124.04
to 107.83 ms and from 123.97 to 107.24 ms. All 258 differential cases and
`/dev/full` passed. A separate probe covered signed-width overflow,
range cursors past Int64, and signed division and zero division.


Indexed fields in checked records moved mixed-report paired medians from
108.40 to 102.25 ms and from 107.73 to 100.56 ms. The public mutable
named-field map remains available. A direct C# probe covered layout
fallback, null and unset fields, and reads and writes through the map.

Reading the UTF-16 length of ASCII strings directly moved the next paired
medians from 103.94 to 94.47 ms and from 100.38 to 92.64 ms. The Unicode
path still counts runes. Both changes passed all 258 differential cases
and `/dev/full`.


The in-bounds helper uses the concrete CLR list indexer when available.
Paired full-workload medians moved from 91.53 to 90.02 ms and from
90.86 to 89.25 ms, with the sample medians within 0.4 ms. All 258
differential cases and `/dev/full` passed.


The local handoff checkpoint uses the portable IL target and the standard
JIT. The latest paired medians reached 90.02 and 89.25 ms on the original
81-report workload. The last separate CPython comparison was 85.64 ms.
The 81-report target remains open. Indexed record layout, ASCII length,
and concrete list indexing each passed the existing differential suite.
Separate trials of direct CLR constants, bulk byte validation, inlining
hints, an ASCII byte cursor, typed record reads, and a hand-written
short-decimal parser did not consistently reduce paired wall time.

### Results after the optimization passes

The table below is a fresh-process three-engine run at commit
`44eb3cf1e` on December 6, 2026, on the same Linux x86-64 host as the
earlier measurements. Times are medians in milliseconds and include
process startup.

| Workload | CPython 3.14 | Native Imre | Packaged .NET |
| --- | ---: | ---: | ---: |
| Telemetry, five pairs | 13.22 | 2.26 | 29.56 |
| Telemetry, 4,096 pairs and 81 reports | 84.48 | 5.09 | 66.38 |
| Luhn | 102.02 | 2.25 | 40.97 |
| Route planner | 41.08 | 4.04 | 60.31 |
| Base45 | 121.19 | 3.10 | 52.90 |
| Inventory, dense | 89.23 | 77.94 | 106.84 |
| Inventory, sparse | 77.40 | 36.99 | 132.47 |

The managed mixed telemetry report went from 644.66 ms in the first
packaged build to 66.38 ms, and is now faster than CPython on that
workload, on Luhn and on Base45. Native Imre is faster than the managed
package on every workload. Later commits on this branch add concrete CLR
record classes, loop fusion and split-field passes, coalesced writes and
typed container IL. In paired runs against its parent, the record-class
change measured 62.68 and 59.79 ms on the mixed report.

At the branch head, built against cilly from GitHub, all 258 telemetry
differential cases and the `/dev/full` case matched across CPython 3.14,
native Imre and .NET 11.

## Dependency review

The fork pins the optional `cilly-net` registry package to version `0.1.1`.
The Rust import name is `cilly`, and the package retains attribution to
Michał Kostrubiec (FractalFir) and the upstream contributors. Its separate
runtime-profile package is also published at version `0.1.1`. Cargo can
resolve both through the registry, and only the managed feature builds them.
[Standalone cilly](https://github.com/sharifhsn/cilly) ·
[Registry package](https://crates.io/crates/cilly-net/0.1.1)

The registry-backed build passed all 258 telemetry cases and the
`/dev/full` check. The two DLLs and runtime configuration were
byte-identical to the previous Git-backed bundle.
