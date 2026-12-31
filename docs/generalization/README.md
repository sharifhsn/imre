# Compiler generalization audit

## Verdict

The pre-audit compiler produced wrong output for **22 of 183 programs**.
Sixteen involved `callback.__self__.name`, and six involved
reuse of single-pass constructor inputs. Of those 22 programs,
**5 now match CPython** and **17 are rejected before execution**. No formerly correct program in this set regressed.
Another **18 previously refused programs** now run. See the
[per-family counts](results.md) and paired [before](before.jsonl) and
[after](after.jsonl) records. These are deliberately selected cases,
including counterexamples found during review. They cannot estimate
error rates in arbitrary Python packages.

| Programs by outcome | All attempted native modes matched | Wrong output | Neither check accepted |
|---|---:|---:|---:|
| Before | 64 | 22 | 97 |
| After | 87 | 0 | 96 |

Full checking accepted 80 programs before and 81 after.
The other 6 matches on the final compiler required reachable checking.
The 96 refusals comprise 58 counterexamples and 38 known coverage
gaps, including 17 prior miscompilations. Both groups are valid Python.
A counterexample breaks an assumption needed for a particular native
translation. Some are refused by earlier checks. For example, `callable_final` stops at the import of
`typing.final`, so it offers no evidence about decorator lowering.
The report requires the specific owner or iterator diagnostic in both
checking modes for the reader and constructor counterexamples.

## Review scope

I compared all 188 changed files under `crates/` from the parent of
BLACK32 (`ab39bb10`) to the performance checkpoint (`f676baf9`).
I screened 23,198 newly seen lines and traced selected paths across
15 language and runtime families. Two holdout groups bring the test
count to 17 families. I found no dispatch by Click or Black package path.
I did find source assumptions such as a slot named `exit_code`.
See [findings and limits](findings.md) for the source screen, further
references, failure mechanisms and remaining assumptions.

The line numbers refer to the pre-audit snapshot. Each link opens the
corresponding file in the current tree.

| Families | Programs | Pre-audit source | Finding or change |
|---|---:|---|---|
| Readers and callbacks | 32 | [`frontend.rs:12279`](../../crates/imre-compiler/src/frontend.rs) | Typed methods keep their receivers. Unknown owners and file name types now block the lookup. |
| Exceptions and receivers | 17 | [`classes/exceptions.rs:53`](../../crates/imre-compiler/src/classes/exceptions.rs) | Binding and layout checks now allow renamed slots and receivers while preserving positional arguments. |
| Dataclasses and regex | 29 | [`frontend/record_inputs.rs:16`](../../crates/imre-compiler/src/frontend/record_inputs.rs) | The checker verifies builtin bindings and receiver collisions. Fixed and escaped literals share word assertions. |
| Streams and unions | 21 | [`frontend/stream_guards.rs:41`](../../crates/imre-compiler/src/frontend/stream_guards.rs) | Guard-based stream narrowing remains limited. Altered fallbacks and observable finalizers were refused. |
| Paths, tuples and generators | 24 | [`frontend/records.rs:2408`](../../crates/imre-compiler/src/frontend/records.rs) | List conversion requires a single use of the iterator. Explicit rebinding works. Only two programs specifically stress paths. |
| Imports and reachability | 30 | [`modules/local_imports.rs:229`](../../crates/imre-compiler/src/modules/local_imports.rs) | Relocated siblings worked. Several observable initializers and shadowed imports were refused. Some checks depend on the pinned stdlib. |
| Weak caches, cycles and initialization | 17 | [`frontend/recursive_fields.rs:10`](../../crates/imre-compiler/src/frontend/recursive_fields.rs) | Tests cover retained roots, duplicate links and partial publication. General finalizers and arbitrary cycles remain open. |

## Independent programs and regression gates

The runner extracts the original Python trees from three pinned wheels
and imports them from an isolated site directory. The digests are in
`tests/generalization_cases.py`. Packaging metadata, plugins and extension
loading were outside this test. **3/8 package import probes** ran
under reachable checking. They exercised iniconfig 2.1.0 comment detection,
Unicode sections, continuation values and five malformed inputs via
`parse_lines` and `ParseError`. Full checking still stops at
`iniconfig/__init__.py:116` and the public `IniConfig` driver fails both
checks. Wildcard imports stop more-itertools 10.8.0. Missing
`collections.abc.ItemsView` and `gzip.GzipFile` stop boltons 25.0.0.
**3/5 isolated bodies** ran in both modes and matched their imported
Python references (`take`, `a10n`, `iscommentline`). The compound
recipes and lstrip slices failed.

The final compiler matched CPython 3.14.5 on **31/31 tokenize CLI
cases** each at O0, plain-native O0, O3 and ASan O0. Across the 183
audit programs, all 342 native executions matched exit status, stdout,
stderr and output-file digests. The ASan build instruments generated
code, with leak detection disabled and the Rust archive uninstrumented.

The [unchanged diagnostic canary](canary.json) reproduced 12 Python
references, 24 gate runs and six sanitizer outcomes. The SHA-256 of
the 11,354,053-byte report was
`476fd87e01ce10396a23938db0d9e7e442c7fdb6d3969c8914c99b6f823d2fa0`.
All three weak-key checks ended with zero survivors. At full linkage
92,466 keys cleared during periodic collection and 13,134 during
the final sweep. The [performance baseline](../../benchmarks/diagnostic_report/BASELINE.md)
is unchanged. No fresh timing claims are made here.

## Ranked next work

1. Resume the unchanged Click and Black drivers at their recorded
   failures. Work on guarded object projections, closed recursive type
   aliases and inherited initialization. Require actual CLI output and
   error parity and recheck these independent holdouts.
2. Keep the corrected callback and constructor gates. Extend first-class
   cursors through constructor inference and handle typed bytes or
   descriptor names before broadening those paths. Add tests for
   conditional imports and weak owners during exceptions.
3. Expand general dependency handling and complete the unresolved cases
   in [the results](results.md). Keep speculative optimization behind the
   real CLI gates and preserve the measured performance series.

[Reproduction and evidence](reproduce.md)
