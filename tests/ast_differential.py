"""Compare Ruff-backed fields, literals and UTF-8 positions with CPython 3.14."""
import argparse
import ast
from collections import Counter
import json
from pathlib import Path
import struct
import subprocess
import sys
import tokenize
import warnings

ROOT = Path(__file__).resolve().parents[1]


def records(value, field=""):
    if isinstance(value, ast.AST):
        span = ""
        if hasattr(value, "col_offset"):
            span = f"@{value.lineno},{value.col_offset},{value.end_lineno},{value.end_col_offset}"
        yield f"{field}n{type(value).__name__}{span}"
        for name, child in ast.iter_fields(value):
            yield from records(child, name + "=")
    elif isinstance(value, list):
        yield f"{field}l{len(value)}"
        for child in value:
            yield from records(child)
    elif value is None:
        yield field + "-"
    elif value is Ellipsis:
        yield field + "..."
    elif isinstance(value, bool):
        yield field + str(value).lower()
    elif isinstance(value, int):
        yield f"{field}i{value}"
    elif isinstance(value, str):
        yield field + "s" + value.encode("utf-8", "surrogatepass").hex()
    elif isinstance(value, bytes):
        yield field + "b" + value.hex()
    elif isinstance(value, float):
        yield field + "f" + struct.pack(">d", value).hex()
    elif isinstance(value, complex):
        assert value.real == 0.0
        yield field + "j" + struct.pack(">d", value.imag).hex()
    else:
        raise TypeError(value)


def cases(inputs):
    examples = [
        "",
        "u'x'; U'y'; 'a' u'b'; u'a' 'b'; br'\\n'; b'a' b'b'; ...",
        "π = ('é', 0x123456789abcdef123456789abcdef, 1.2e-7, 2j, True, False, None)\r\n",
        "del a[1], (b, c)\na[b:c, d:e:f] = a[:, *idx]\n",
        "def f(a: int = 2, /, b=3, *args: str, c, d=4, **kw): return a, b",
        "from ..m import y as z\nimport a.b,c as d\nglobal x,y\n",
        "@x(a)\n# c\n@z\nasync def f[T](a: T, /, b: str='') -> T:\n async for x in a:\n  await x\n",
        "type Seq[T: int = int, *Ts, **P] = tuple[T, *Ts]",
        "try: pass\nexcept* (Exception, ValueError) as e: raise e from None\n",
        "x = [i for i in seq if (k := i)]\ny = f(*args, k=kw, **opts)\n",
        "if a: pass\nelif b: pass\nelif c: pass\nelse: pass\n",
        "match a:\n case (None | True) as t if t: pass\n case X(1, y=[h, *t]): pass\n case {'k': _, **d}: pass",
        'f"{a:}{b!s:>{w}} {x= } {q=:04d}" f"..."',
        'f"ab" f"cd" "hi" f"{x=!s:>{y}}!"',
        't"hi { x + 2   =   !s:>5} yes { (q) }"',
        "x = 0  # type: int\n# type: ignore[union-attr]\n",
        "def f(a,  # type: int\n b  # type: str\n):  # type: (...) -> bool\n return True",
        "for x in xs:  # type: str\n with open(x) as f:  # type: IO\n  pass",
        "def f(x: (int) = (7), /, y: (list[str]) = [], *v: int, flag=False, **kw): pass",
        "answers = collect(x for x in xs if a <= x < b != c)\nother = f((x for x in xs), 2)",
        'f"π { (foo(x) + 0x12) = !s:>{w}}" f"{x =}"',
        "match obj:\n case {'a': Point(x, y=y), 'b': [a, b], **rest}: pass",
        "try: work()\nexcept* ValueError: pass\nexcept* TypeError as exc: raise\nfinally: end()\n",
        "try: work()\nexcept ValueError: pass\nexcept* TypeError: pass\n",
        "def broken(: pass",
    ]
    for comments in (False, True):
        for i, src in enumerate(examples):
            yield f"example-{i}", src, "exec", 14, comments
    yield "interactive", "x=1; print(x)", "single", 14, False
    yield "multiline", "a=1\nb=2", "single", 14, False
    yield "expression", "(x if c else y)", "eval", 14, False
    yield "version", "match x:\n case _: pass\n", "exec", 9, False
    if inputs:
        corpus = json.loads((ROOT / "benchmarks/black/python.json").read_text())
        for repo, case in corpus["cases"].items():
            for path in case["outputs"]["cpython"]:
                with tokenize.open(inputs / repo / path) as src:
                    code = src.read()
                for comments in (False, True):
                    yield repo + "/" + path, code, "exec", 14, comments


def compare(program, src, mode, version, comments):
    with warnings.catch_warnings():
        warnings.simplefilter("ignore", SyntaxWarning)
        try:
            root = ast.parse(src, mode=mode, feature_version=(3, version), type_comments=comments)
        except SyntaxError:
            root = None
    proc = subprocess.run(
        [program, mode, str(version), str(int(comments))],
        input=src.encode(), capture_output=True, timeout=30,
    )
    if proc.returncode not in (0, 2):
        raise RuntimeError((proc.returncode, proc.stderr.decode(errors="replace")))
    if root is None:
        return ("ok", 0, "") if proc.returncode == 2 else ("accepted", 0, "")
    if proc.returncode == 2:
        return "refused", 0, proc.stderr.decode().strip()
    actual = proc.stdout.decode("ascii").splitlines()
    expected = list(records(root))
    if actual == expected:
        return "ok", len(expected), ""
    positions = ""
    for i, (a, b) in enumerate(zip(actual, expected)):
        if a != b:
            diff = f"{i} expected {b[:98]} got {a[:98]}"
            if a.partition("@")[0] != b.partition("@")[0]:
                return "fields", len(expected), diff
            positions = positions or diff
    if len(actual) != len(expected):
        return "length", len(expected), f"{len(actual)} != {len(expected)}"
    return "positions", len(expected), positions


def main():
    if sys.version_info[:2] != (3, 14):
        raise SystemExit("Run with CPython 3.14")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("program", type=Path)
    parser.add_argument("--inputs", type=Path)
    args = parser.parse_args()
    counts = Counter()
    total = 0
    for label, src, mode, version, comments in cases(args.inputs):
        outcome, n, info = compare(args.program.resolve(), src, mode, version, comments)
        counts[outcome, comments] += 1
        if outcome != "ok":
            print(outcome, int(comments), label, info, flush=True)
        else:
            total += n
    print(dict(counts), "matching records", total)
    return int(any(kind != "ok" for kind, _ in counts))


if __name__ == "__main__":
    sys.exit(main())
