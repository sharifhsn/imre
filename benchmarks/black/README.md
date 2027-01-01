# Unmodified Black on Imre

The question is whether Imre can compile the original `black/__main__.py`,
run the formatter safely, and produce the same files as CPython Black.
[The CLI suite](../../docs/real-cli.md) checks diagnostics, exit status,
stdin, file changes and errors. This experiment adds complete source
directories from four projects. The files [listed here](inputs.json) are
inputs for the formatter. The formatter itself comes from the pinned pure
Python wheel, including when it formats its own code.

## Recorded reference

[python.json](python.json) contains **CPython results only**. Black 26.12.0
on CPython 3.14.5 completed all four invocations and a second `--check`
pass on each result. The input comprised 2,283,701 bytes. Black rewrote
78 of 166 files. No native success or speed ratio follows from this run.

| Project | Source directories | Python files | Rewritten |
| --- | --- | ---: | ---: |
| [Black 26.12.0](https://pypi.org/project/black/26.12.0/#files) | Source distribution, `src` | 43 | 10 |
| [Ruff](https://github.com/astral-sh/ruff/tree/091d4521d657eaf85659b8f20830507f99bb532c/scripts) | `scripts` | 29 | 7 |
| [uv](https://github.com/astral-sh/uv/tree/6b2d39dcc390293d51c9c0d2bbcd650f4bcbfdce/scripts) | `scripts` | 33 | 1 |
| [CPython](https://github.com/python/cpython/tree/5607950ef232dad16d75c0cf53101d9649d89115/Lib) | `Lib/{asyncio,collections,json,unittest,urllib}` | 61 | 60 |

To audit the checked-in report, run these commands in this directory.

```sh
python3.14 -BS verify.py
python3.14 -BS -m unittest -v test_compare.py
```

## Rebuild the inputs

Use Linux with a UTF-8 locale, Git, curl, GNU tar, CPython 3.14.5 with pip
and a fresh scratch directory outside the checkout. The default mask
below also fixes the permissions of the extracted wheels. The Black source
archive includes a generated version file. A Git checkout alone would
omit it.

```bash
set -euo pipefail
umask 077
work=$(mktemp -d)
mkdir -p "$work"/{inputs/black,wheels,stdlib}
python3.14 -m pip download --only-binary=:all: --platform any --abi none \
    --dest "$work/wheels" black==26.12.0 click==8.5.1 mypy-extensions==1.2.0 \
    packaging==26.4 pathspec==1.1.1 platformdirs==4.16.0 pytokens==0.4.1
curl -fsSL https://files.pythonhosted.org/packages/source/b/black/black-26.12.0.tar.gz \
    -o "$work/black.tar.gz"
echo "2b60cd9e63f3d3e792766392fcefc6319a5d061d087a923e4d794df908c53824  $work/black.tar.gz" | sha256sum -c -
tar -xzf "$work/black.tar.gz" --strip-components=1 -C "$work/inputs/black" \
    black-26.12.0/src black-26.12.0/pyproject.toml

python3.14 -BS - "$work" <<'PY'
import subprocess
import sys
import sysconfig
from pathlib import Path
from corpus import PROJECTS, digest

work = Path(sys.argv[1])
for name, project in PROJECTS.items():
    if name == "black":
        continue
    folder = work / "inputs" / name
    folder.mkdir()
    def git(*args):
        subprocess.run(["git", *args], cwd=folder, check=True)
    git("init", "-q")
    git("remote", "add", "origin", f"https://github.com/{project['repository']}.git")
    git("fetch", "--depth=1", "--filter=blob:none", "origin", project["revision"])
    git("sparse-checkout", "init", "--cone")
    git("sparse-checkout", "set", *project["paths"])
    git("checkout", "--detach", project["revision"])

for name, expected in {
    "token.py": "61d4270311099c8a0c0b2e45fb363fd1c4e347a720bcc25f682b63dc28c34234",
    "tokenize.py": "65ba1bacdc42e768382208ff27f3001ee77d9d61aafba686c67652d22b84b330",
}.items():
    source = Path(sysconfig.get_path("stdlib")) / name
    if digest(source) != expected:
        raise ValueError(f"expected CPython 3.14.5 source for {name}")
    (work / "stdlib" / name).write_bytes(source.read_bytes())
PY
python3.14 -BS corpus.py "$work/inputs"
```

The runner compares the inventory and SHA-256 of every input, checks all
seven wheel hashes before use and extracts each distribution to one fresh
directory. It rechecks the original wheel files, the inputs and the
executables after running. The standard library directory matches the
one used by [real_cli.py](../../tests/real_cli.py).

## Reproduce correctness checks

In the same shell, choose one available CPU. The checked-in reference used
CPU 4. This flag sets affinity for the compiler and its children too.

```bash
cpu=$(python3.14 -IS -c 'import os; print(min(os.sched_getaffinity(0)))')
common=(--inputs "$work/inputs" --wheels "$work/wheels" --cpu "$cpu")
python3.14 -BSu compare.py "${common[@]}" --python-only --output "$work/reference.json"
python3.14 -BS verify.py "$work/reference.json"
```

For the native run, build the compiler and runtime together from the same
checkout. The benchmark uses the Imre default reachable build at O3 with
an empty executable cache. A compile failure leaves an incomplete report
with the diagnostic and exits unsuccessfully. Always check the verifier
exit status. Each run needs a new output path.

```bash
(cd ../.. && cargo build --locked --release --workspace)
native=(--compiler ../../target/release/imre --runtime ../../target/release/libimre_runtime.a
        --clang "$(command -v clang-18)" --stdlib "$work/stdlib")
python3.14 -BSu compare.py "${common[@]}" "${native[@]}" --output "$work/native.json"
python3.14 -BS verify.py --native "$work/native.json"
```

## Check the native syntax trees

[The syntax comparison](ast.json) runs stock Black on CPython with safe
formatting and a second check. It verifies the pinned output digests, calls
Black's `assert_equivalent` on every file pair and checks the native Ruff
projection against the tree returned by Black's own `parse_ast` before
and after formatting. The traversal compares every node kind, field,
literal, list and source position before Black normalizes the trees.

All 166 file pairs passed on 31 December 2026 with **1,125,332 matching
records**. Changing a literal in a control case changed the normalized
tree. The normalization digests come from Black running on CPython.
This test isolates the parser. It does not measure native CLI performance.

After rebuilding the inputs, run these commands from this directory.

```bash
(cd ../.. && cargo build --locked -p imre-ast --example python_tree)
python3.14 -BS verify_ast.py --inputs "$work/inputs" --wheels "$work/wheels" \
    --program ../../target/debug/examples/python_tree --output "$work/ast.json"
cmp ast.json "$work/ast.json"
```

## Compile the parser entry points

[This comparison](bridge.json) runs the same source through CPython 3.14.5
and Imre. The harness checks the wheel and source hashes, then copies the
imports and both `_parse_single_version` and `parse_ast` directly from
`black/parsing.py`. It appends a driver that prints the breadth-first
sequence of node classes, field names, list sizes, child classes and
scalar types and representations. Each process reads one file. We compare
every byte before hashing the outputs in sorted relative-path order.
Nonzero exits, stderr and timeouts are failures.

On 31 December 2026 the compiler at
[`db8bd3b49`](https://github.com/sharifhsn/imre/commit/db8bd3b49e1294c555a54967eb7493cce6a5cd72)
matched all **846,707 lines** in 166 files from the four repositories in
optimized and AddressSanitizer builds. Seven
additional probes exercise syntax rejection, the type-comment retry path,
type parameters and Unicode. This comparison isolates the two functions
from the rest of Black. The formatter and its semantic checks require
separate tests.

With the inputs and wheels prepared above and the matching release
compiler and runtime, run from this directory.

```bash
parser=(python3.14 -BS verify_bridge.py --wheels "$work/wheels")
"${parser[@]}" --prepare "$work/reader.py"
../../target/release/imre build --opt-level 3 --no-cache \
    --runtime ../../target/release/libimre_runtime.a --clang "$(command -v clang-18)" \
    -o "$work/reader" "$work/reader.py"
"${parser[@]}" --inputs "$work/inputs" --program "$work/reader" --output "$work/bridge.json"
cmp bridge.json "$work/bridge.json"
```

For an ownership check, rebuild with `--sanitize` and the system allocator
runtime, then rerun the comparison with
`ASAN_OPTIONS=detect_leaks=1:halt_on_error=1`.

## Validate the compiled equivalence walk

[The normalization comparison](strings.json) includes the unmodified
`parse_ast`, `stringify_ast` and helpers from the pinned wheel. Only
the imports required by those functions and a standard input driver
are added. The same CPython Black run as above formats the repositories,
checks idempotence, and calls `assert_equivalent`. Imre parses each
original and each formatted file and emits Black's complete normalized
tree. A single byte of disagreement with CPython fails the run. A
negative control checks that changing a literal changes the tree.

On 31 December 2026, [Imre a7593c472](https://github.com/sharifhsn/imre/commit/a7593c4726b3feb82c26771d9afceac8753b3a59)
passed all 332 comparisons across 166 pairs, including 78 changed files,
with optimization level 3, AddressSanitizer and leak detection enabled.
The 1,125,332 records in the report count raw syntax comparisons before
normalization. The per-project hashes cover the matching normalized
trees. This tests the semantic representation used by Black. The full
CLI must still pass the separate formatter check.

From this directory, with the same inputs, `python_tree` and a matching
system allocator runtime built as described above, run

```bash
python3.14 -BS verify_bridge.py --wheels "$work/wheels" \
    --prepare-stringifier "$work/strings.py"
../../target/release/imre build --opt-level 3 --no-cache --sanitize \
    --runtime ../../target/release/libimre_runtime.a --clang "$(command -v clang-18)" \
    -o "$work/strings" "$work/strings.py"
ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 python3.14 -BS verify_ast.py \
    --inputs "$work/inputs" --wheels "$work/wheels" \
    --program ../../target/debug/examples/python_tree \
    --stringifier "$work/strings" --output "$work/strings.json"
cmp strings.json "$work/strings.json"
```

## Validate notebook syntax visitors

[The visitor comparison](visitors.json) checks the unmodified
`CellMagicFinder` and `MagicFinder` classes, their result records,
and both guard helpers from Black's `handle_ipynb_magics.py`. The driver
parses Python source in the form produced by IPython's input transformer.
It prints the selected cell header and body and the command text, line
and UTF-8 column for each entry in traversal order. Both visitors share
the parsed tree. This test covers syntax analysis after input transformation.

[Imre 1432c460f](https://github.com/sharifhsn/imre/commit/1432c460fde2fe93aff692585726f33547f237c4)
matched CPython 3.14.5 on 20 cases in optimized and AddressSanitizer
builds. The inputs include nested calls, multiple commands on a line,
Unicode columns, annotated assignments and similar calls that must be ignored.

```bash
visitors=(python3.14 -BS verify_visitors.py --wheels "$work/wheels")
"${visitors[@]}" --prepare "$work/visitors.py"
../../target/release/imre build --opt-level 3 --no-cache --sanitize \
    --runtime ../../target/release/libimre_runtime.a --clang "$(command -v clang-18)" \
    -o "$work/visitors" "$work/visitors.py"
ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 "${visitors[@]}" \
    --program "$work/visitors" --output "$work/visitors.json"
cmp visitors.json "$work/visitors.json"
```

## Check the tokenizer used by Black

[Imre `120a756d`](https://github.com/sharifhsn/imre/commit/120a756d0d4bd369553f655676959d0e1a8a6731)
compiled the unmodified `pytokens` 0.4.1 iterator. The optimized and
AddressSanitizer runs produced [the same report](iterator.json).
The verifier compares the kind, absolute start and end indices, and both
line and column pairs for every token against CPython's call to the
package's public `tokenize` function. It checks stdout byte for byte
and rejects diagnostics. The source is decoded with `tokenize.open`.

| Project | Files | Matching tokens |
| --- | ---: | ---: |
| Black | 43 | 155,422 |
| Ruff | 29 | 54,038 |
| uv | 33 | 56,556 |
| CPython | 61 | 209,903 |
| Total | 166 | 475,919 |

The constructor check uses the default issue-handling setting and
keeps f-string tokens separate. It exercises the dependency independently
of Black's token translation, parsing and formatting. The report hashes
each file's token stream, then hashes those digests in sorted path order.

```bash
tok=(python3.14 -BS verify_tokens.py --wheels "$work/wheels" --iterator)
"${tok[@]}" --prepare "$work/iter"
for mode in optimized sanitized
do
    flags=()
    if [ "$mode" = sanitized ]; then flags=(--sanitize); fi
    ../../target/release/imre build "$work/iter/driver.py" --no-cache --opt-level 3 \
        --site-packages "$work/iter/site" --stdlib-dir "$work/stdlib" --reachable-only \
        --runtime ../../target/release/libimre_runtime.a --clang "$(command -v clang-18)" \
        "${flags[@]}" -o "$work/iter/$mode"
    ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 "${tok[@]}" --inputs "$work/inputs" \
        --program "$work/iter/$mode" --output "$work/iter/$mode.json"
    cmp iterator.json "$work/iter/$mode.json"
done
```

[Imre `feee24d0`](https://github.com/sharifhsn/imre/commit/feee24d05355f7615add752eebfd4119710ba829)
compiled the public `pytokens.tokenize` entry point as well. Both builds
matched [the public entry point report](tokens.json). The per-project
counts and digests match the constructor check. The driver digest and
entry name differ. To reproduce, repeat the commands above with
`--iterator` removed, replace `$work/iter` with a fresh `$work/public`
directory throughout, and compare each report with `tokens.json`.

## Check project discovery

[Imre 756a3d08](https://github.com/sharifhsn/imre/commit/756a3d08f32e66d7146e26adbd09378056b19770)
matched Black 26.12.0 on all 80 root and reason pairs in each of three
builds. The [report](roots.json) covers all eight input directories across
the four repositories and eight additional layouts, including a Git file,
nested markers, invalid TOML and missing markers. Each directory gets a
fresh process. Five calls exercise paths, strings, stdin substitution,
multiple sources, empty input and cache reuse. Output bytes are compared
before stripping the temporary directory prefix.

The CPython reference imports the whole wheel. The native driver copies
four functions verbatim from the verified `black/files.py`, including
decorators, and supplies their imports. This measures a component of source
discovery. Running the CLI, filtering files and formatting them remain
separate checks. Use a temporary directory with no ancestor project markers.
The script needs the three pinned root configuration files as well as the
source files in the corpus.

```bash
roots=(python3.14 -BS verify_roots.py --wheels "$work/wheels")
"${roots[@]}" --prepare "$work/roots"
for mode in opt plain asan; do
    case "$mode" in
        opt)   flags=(--opt-level 3) ;;
        plain) flags=(--opt-level 0 --plain-native) ;;
        asan)  flags=(--opt-level 3 --sanitize) ;;
    esac
    ../../target/release/imre build "$work/roots/driver.py" --no-cache --reachable-only \
        --site-packages "$work/roots/site" --stdlib-dir "$work/stdlib" \
        --runtime ../../target/release/libimre_runtime.a --clang "$(command -v clang-18)" \
        "${flags[@]}" -o "$work/roots/$mode"
    ASAN_OPTIONS=detect_leaks=1:abort_on_error=1 "${roots[@]}" --inputs "$work/inputs" \
        --program "$work/roots/$mode" --output "$work/roots/$mode.json"
    cmp roots.json "$work/roots/$mode.json"
done
```

## Measure formatter performance

After the native correctness check, use an otherwise idle CPU and a pinned
Ruff build. The report includes the executable hashes and Ruff version.
Record the Imre revision, CPU model, power settings and competing load
alongside each performance report. For Ruff 0.16.1 installed in a dedicated
environment, use the following commands.

```bash
python3.14 -m venv "$work/ruff"
"$work/ruff/bin/python" -m pip install --only-binary=:all: ruff==0.16.1
python3.14 -BSu compare.py "${common[@]}" "${native[@]}" \
    --ruff "$work/ruff/bin/ruff" --samples 12 --output "$work/timed.json"
python3.14 -BS verify.py --native --timed "$work/timed.json"
```

Each project runs in a fresh directory with every input explicitly named,
a clean home and cache, and mode 0644. Both Black runs use safe formatting,
one worker, no cache and a line length of 88. Ruff runs `format` with
one Rayon thread, isolated configuration, no cache, line length 88 and
target Python 3.14. Ruff can format differently. Each such path appears
in `ruff_differs_from_black`. CPython Black determines the required bytes
and file modes for Imre.

Each engine must first format successfully and pass an untimed idempotence
check. An invocation must exit zero, produce no output in quiet mode and
leave the full file inventory intact. Each timed round starts from the
original inputs. Six rounds cover all six execution orders once. The timer
includes process startup, file reads, formatting and writes. Compilation,
input staging, idempotence checks and hashing fall outside the timer.
The verifier checks every round and recomputes the median wall times
from the raw nanosecond samples. An Imre / Ruff ratio above one means
Imre took longer.

## Check ignore rules

[Imre d4ea3d7e](https://github.com/sharifhsn/imre/commit/d4ea3d7e509af9bb12e27e54733075111e9ea0ef)
compiled the installed Pathspec 1.1.1 package and the verbatim
`_path_is_ignored` function from Black 26.12.0. The CPython 3.14.5 oracle
imports the full Black wheel. Plain O0, optimized O3 and O3 with
AddressSanitizer each matched all [372 decisions](ignore.json) byte for byte.

Each of the 166 names in the pinned Black, Ruff, uv and CPython manifests
and 20 additional paths is tested both as a file and as a directory. The
test supplies a root and a nested set of ignore rules. These exercise
anchoring, negated patterns, character classes, escaped prefixes, Unicode
and traversal outside the nested ignore directory. The driver constructs
the rules directly. Reading a project's ignore files and formatting source
through the whole CLI remain separate integration checks.

Run from this directory with the wheels staged as above.

```bash
ignore=(python3.14 -BS verify_ignore.py --wheels "$work/wheels")
"${ignore[@]}" --prepare "$work/ignore"
for mode in opt plain asan; do
    case "$mode" in
        opt)   flags=(--opt-level 3) ;;
        plain) flags=(--opt-level 0 --plain-native) ;;
        asan)  flags=(--opt-level 3 --sanitize) ;;
    esac
    ../../target/release/imre build "$work/ignore/driver.py" --no-cache --reachable-only \
        --site-packages "$work/ignore/site" --runtime ../../target/release/libimre_runtime.a \
        --clang "$(command -v clang)" "${flags[@]}" -o "$work/ignore/$mode"
    ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 "${ignore[@]}" \
        --program "$work/ignore/$mode" --output "$work/ignore/$mode.json"
    cmp ignore.json "$work/ignore/$mode.json"
done
```
