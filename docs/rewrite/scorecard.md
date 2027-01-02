# Compiler scorecard

Use the [survey driver](../../benchmarks/rewrite/score.py) on the working
tree. These counts include generator expressions and eager comprehensions.
The applications use CPython 3.14.5 sources. A locally clear function
has no issue attributed to its own live operations, unsupported operation,
unresolved result or unbounded kind set. A clear module meets that test for
all reached functions. Neither counts as a compiled dependency. A verified
physical plan requires the complete program to pass layout verification.

| Probe | Live modules / locally clear | Live functions / locally clear | Bottom / unbounded SSA values | Issues | Verified bodies |
|---|---:|---:|---:|---:|---:|
| Black 26.12.0 safe format | 177 / 25 | 414 / 94 | 2,662 / 2,891 | 932 | 0 |
| pytest 9.2.0 fixture and parameters | 218 / 30 | 593 / 128 | 2,846 / 5,862 | 1,160 | 0 |
| ast.parse | 3 / 3 | 4 / 4 | 0 / 0 | 0 | 4 |

CPython formatted `x = 1` and ran two tests. Neither application links on
Imre. No end-to-end speed comparison is available. A separate native
metadata probe matched 131 lines of CPython output at O0 and O3.
The [native parser](native.md#python-syntax) ran `ast.parse` on 24 Black and 81
pytest sources. All 741 and 2,855 lines of root counts and top-level
statement types and positions matched CPython. The expanded corpus check
matched all 644,321 lines including recursive visits, field values and child
order (O0 with ASan and UBSan). Sparse edits, wide literals, missing fields
and nested traversal passed focused O3 tests in both integer policies.
The wrap64 reference explicitly reduces materialized integer literals.

The [Black visitor](native.md#text-bytes-and-blacks-equivalence-visitor)
matched Black 26.12.0 on the same 105 files plus five fixtures. All
1,034,741 lines matched with default integer semantics, O3 and UBSan.
Output SHA-256 was
`6338ff15f1d3d09b674fd1670b9c414611fc6f299abc497c2adab5fe3bac5ef9`.
The probe caught a disjoint AST family surviving a positive class test.
A smaller join check caught a missing length field on inline lists.


Black and pytest reach six native providers (`_ast`, `_io`, builtins, math,
sys and time), each with partial coverage. Both have unresolved itertools,
platform and threading imports. Class creation accounts for 121 and
149 reported sites respectively. Both resolve all 15 currently reached
math members. Full random.py still requires native dependencies.

## Demand discovery

One control pair per input on CPU 4 using the same local edit binary,
Ruff `48a1d8baa`, CPython sources even for Go and TAQ, and no concurrent
build. Each pair shows eager then demand, with order reversed for three
inputs. Set `IMRE_EAGER_SOURCES=1` for the control. Times cover the
survey process, including analysis. These single observations are useful
for triage. In particular pytest showed no wall time improvement.

| Input | Functions built | Wall s | Peak KiB |
|---|---:|---:|---:|
| ast.parse | 10,069 → 35 | 3.35 → 0.04 | 163,172 → 16,488 |
| Go | 10,111 → 511 | 3.68 → 0.40 | 165,112 → 24,348 |
| TAQ | 10,086 → 1,631 | 4.77 → 2.15 | 168,020 → 46,272 |
| Black | 12,356 → 8,198 | 10.05 → 8.57 | 217,832 → 157,852 |
| pytest | 13,082 → 8,898 | 12.67 → 12.76 | 239,084 → 175,784 |

Live function and module counts and issue counts agree for all five.
TAQ needed one expansion. AST has one fewer unresolved value and Go's
block count changed. The remaining cost on both applications is mostly
analysis. Compiling the optimized local ty dependency took 106 s once.
A driver rebuild with warm dependencies took under eight seconds including
lock wait. Keep that dependency graph stable between edits.

## Codon

[Recorded comparisons](../../benchmarks/rewrite/README.md) use different
inputs and revisions. Times below are process medians in ms for selected
matched pairs, **not** a fresh run of the complete suite. The survey of
`bench/codon/*.py` at Codon `e0cf82cc6` uses Imre's native providers.
A plan alone never establishes a runtime win.

| Program | Verified bodies | Default Imre / Codon | wrap64 Imre / Codon | Evidence or next intervention |
|---|---:|---|---|---|
| Binary trees | 9 | 19.71 / 466.27 | 14.29 / 394.31 | Depth 15 repeat won. Earlier noisy wrap64 loss retained |
| Fannkuch | 3 | 48.25 / 82.57 | 53.25 / 80.86 | Quiet CPU repeat won after earlier losses |
| Float | 6 | 199.49 / 1040.17 | 206.48 / 1058.04 | Private record streaming won |
| Go | 37 | 981.84 / 1076.34 | 1043.22 / 1144.77 | Relational run won. CPython random.py path still blocked by math and imports |
| N-body | 6 | 74.58 / 87.00 | 65.31 / 79.88 | Process advantage, smaller inner timing margin |
| Primes | 2 | 7.82 / 34.18 | 8.42 / 67.53 | Recorded reduced input won |
| Spectral norm | 8 | 6.01 / 494.94 | 5.69 / 496.35 | Private computation reuse won |
| Set partition | 3 | 14,650 / 21,276 | 12,446 / 21,276 | [Full size 15](../../benchmarks/rewrite/partition-15/set_partition/summary.json), both won 6/6 after earlier size-12 loss |
| Mandelbrot | 2 | 35,440 / 76,591 | 37,382 / 76,591 | [Original 4096](../../benchmarks/rewrite/mandelbrot-4096/mandelbrot). Both won 6/6. wrap64 still uses wider pixels |
| Chaos | 21 | 3,820 / — | 3,680 / — | [Full 2048²](../../benchmarks/rewrite/chaos-ownership/full.json) CPython image reproduced. Codon 0.20.9 differs by 1,083,171 pixels after decoding. [Codon pixel mismatch](../../benchmarks/codon_native/results/2027-01-01/chaos.json) |
| Word count | 1 | 1,061 / 1,159 | 1,384 / 2,310 | [16 MiB corpus](../../benchmarks/rewrite/words/pull-full). Won 5/6 and 6/6 with high timing variance. Confirm on quieter host |
| TAQ | 0 | blocked | — | Python statistics and its dependencies |
| Sum (historical) | 1 | unscored | — | Separate process and tiny kernel. [Old kernel loss](../../benchmarks/codon_native/results/2027-01-01/README.md) |

The 53 NPBench cases are tracked individually in the survey output.
NumPy array lowering and the input runner are outstanding for all 53.
Full catalogue parity and wins remain open.

## Reproduce and iterate

```sh
taskset -c "$CPU" python3.14 -B benchmarks/rewrite/score.py \
  --compiler "$IMRE" --black "$BLACK_SITE" --pytest "$PYTEST_SITE" \
  --ast --codon "$CODON_CHECKOUT" --output /tmp/imre-survey.json
```

Point the site arguments at separate Python-only installs. The Black
versions are in the [graph inventory](../../benchmarks/rewrite/black-literal-choices.json).
pytest uses iniconfig 2.3.1, packaging 26.4, pluggy 1.7.0 and Pygments
2.21.1. Use `--codon-stdlib` to include the Python library there too.
The JSON has per-module counts, calls, unsupported operations, missing
imports, bounded and unresolved native member reads, source and tool
hashes, times and peak KiB. Times are single observations for triage.

A cold Ruff pin took 200 s. Warm local checkout edits to ty took 48–54 s.
A subsequent frontend plus driver rebuild took 7.1 s. Narrow checks
caught two regressions in the comprehension checkpoint. One lost dense
list reservation. The other grew every instruction from 24 to 28 bytes.
Both are fixed. A schema-only library test rebuild took
4 s and caught a misplaced attribute method after extraction. The
unified import and metadata cases take seconds individually. Compare
against the full library at capability boundaries. Keep broader
integration and release checks separate from the edit loop.
