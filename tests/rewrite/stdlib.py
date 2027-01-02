"""Differential checks using the host's unmodified CPython 3.14 sources."""

import _ast
import argparse
import difflib
import subprocess
import sys
import sysconfig
import tempfile
from pathlib import Path


def ast_metadata():
    yield "import ast, _ast"
    for key, cls in sorted(vars(_ast).items()):
        if key.startswith("_"):
            continue
        if isinstance(cls, int):
            yield f"print(ast.{key}, _ast.{key})"
            continue
        assert isinstance(cls, type) and issubclass(cls, _ast.AST)
        base = "object" if cls is _ast.AST else "ast." + cls.__base__.__name__
        yield (
            f"print(ast.{key} is _ast.{key}, ast.{key}.__module__, "
            f"ast.{key}.__name__, ast.{key}.__qualname__, issubclass(ast.{key}, {base}), "
            f"ast.{key}._fields, ast.{key}._attributes, ast.{key}.__match_args__)"
        )
    yield (
        "print(issubclass(ast.ExtSlice, ast.slice), issubclass(ast.slice, ast.AST), "
        "issubclass(ast.Name, ast.stmt), hasattr(ast.Tuple, 'dims'))"
    )


def ast_parse():
    yield from r'''
import ast
def parse(src, mode):
    return ast.parse(src, mode=mode)
a = parse("x = 1\npass", "exec")
b = parse("α + 2", "eval")
c = parse("print(1)", "single")
print(type(a) is ast.Module, isinstance(a, ast.AST), len(a.body))
print(type(b).__name__, type(b.body).__name__, b.body.end_col_offset)
print(type(c).__name__, len(c.body))
print(type(parse("import os", "exec")).__name__)
print(a.body is a.body, a.body[0] is a.body[0], a.body[1] is c.body[0])
for node in a.body:
    print(node.__class__, node.__class__.__module__)
    print(type(node) is ast.Assign, isinstance(node, (ast.Assign, ast.Expr)))
    print(issubclass(type(node), ast.stmt), issubclass(ast.Pass, type(node)))
try:
    print(a.body[-4].lineno)
except IndexError:
    print("empty")
'''.splitlines()


def ast_fields():
    yield from r'''
import ast
def fields(s):
    rows = ast.parse(s).body
    for x in rows:
        names = x._fields
        print(type(x).__name__, type(names).__name__, names, len(names), sorted(names))
        if names:
            print(names[0], names[-1])
        for key in names:
            print(key)
        print(x._attributes,x._fields == x.__match_args__, x._fields is type(x)._fields)
        print(x._fields == ("value",), type(x)._attributes == x._attributes)
fields("pass\nx=5\n42\nif True: pass\nimport os")
import ast
for s in ast.parse("x=1\n42\nprint(x)\npass").body:
    if isinstance(s,ast.Expr):
        print("Expr",s.value.__class__.__name__, s._fields)
    elif ast.Assign is type(s):
        print("Assign",len(s.targets),type(s.value).__name__)
    elif isinstance(s, ast.Pass):
        print("Pass",s._fields)
    else:
        print("unexpected")
import ast
def names():
    return ast.parse("if True: pass").body[0]._fields
print(names(),names() is names())
print(list(names()),list(names())[0])
def inherit(code):
    x,y,z=ast.parse(code).body
    print(x._attributes is y._attributes,x._fields is z._fields)
inherit("x=1\ny\nz=0")
'''.splitlines()


def ast_flags():
    yield from r'''
import ast
for setting in [True, False]:
    root = ast.parse("x=1  # type: ignore\n", type_comments=setting, feature_version=(3,14))
    print(len(root.type_ignores))
try:
    ast.parse("match x:\n case 1: pass", feature_version=(3,9))
except SyntaxError:
    print("old grammar")
try:
    ast.parse("a=")
except SyntaxError:
    print("syntax")
for src in ("  x=1", "if True:\npass", "x=\x00"):
    try:
        ast.parse(src)
    except SyntaxError as exc:
        print(type(exc).__name__)
print(type(ast.parse("x", feature_version=(3, 256))).__name__)
'''.splitlines()


def ast_ownership():
    yield from r'''
def body(src):
    return compile(src, mode="exec", filename="source", flags=1024).body
first = body("α=2\npass")
for i in range(2500):
    other = body("x = 1\npass\nraise")
print(len(first), len(other), first[-1].lineno)
for i, stmt in enumerate(first):
    print(i, type(stmt).__name__, stmt.lineno, stmt.col_offset, stmt.end_lineno, stmt.end_col_offset)
'''.splitlines()


def ast_corpus(paths):
    """Whole files as data keep filesystem traversal out of the parser check."""
    yield "import ast"
    yield "def inspect(source):"
    yield "    tree = ast.parse(source, type_comments=True)"
    yield "    print(type(tree).__name__, len(tree.body), len(tree.type_ignores))"
    yield "    for x in tree.body:"
    yield "        print(type(x).__name__, x.lineno, x.col_offset, x.end_lineno, x.end_col_offset)"
    for path in sorted(paths):
        yield f"inspect({path.read_text(encoding='utf-8')!r})"


CASES = {
    "ast-metadata": ast_metadata,
    "ast-parse": ast_parse,
    "ast-flags": ast_flags,
    "ast-fields": ast_fields,
    "ast-ownership": ast_ownership,
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--case", action="append", choices=CASES)
    parser.add_argument("--opt-level", choices="0123", default="3")
    parser.add_argument("--ubsan", action="store_true")
    parser.add_argument("--source", type=Path, action="append")
    parser.add_argument("--int-overflow", choices=("python", "wrap64"), default="python")
    opts = parser.parse_args()
    cases = {key: CASES[key] for key in opts.case or ([] if opts.source else CASES)}
    if opts.source:
        cases["ast-corpus"] = lambda: ast_corpus(opts.source)
    if sys.version_info[:2] != (3, 14):
        parser.error("use CPython 3.14 as the target reference")
    with tempfile.TemporaryDirectory() as tmp:
        for name in cases:
            source = Path(tmp) / f"{name}.py"
            source.write_text("\n".join(cases[name]()) + "\n", encoding="utf-8")
            target = Path(tmp) / name
            expected = subprocess.check_output(
                [sys.executable, "-IBS", source], timeout=20
            )
            cmd = [
                opts.compiler.resolve(),
                "build",
                source,
                "-o",
                target,
                "--stdlib",
                sysconfig.get_path("stdlib"),
                "--clang",
                opts.clang,
                "--opt-level",
                opts.opt_level,
                "-C",
                f"int-overflow={opts.int_overflow}",
            ]
            if opts.ubsan:
                cmd.append("--ubsan")
            subprocess.run(cmd, check=True, timeout=120)
            actual = subprocess.check_output([target], timeout=20)
            if actual != expected:
                delta = difflib.unified_diff(
                    expected.decode().splitlines(True),
                    actual.decode().splitlines(True),
                    fromfile="CPython",
                    tofile="Imre",
                )
                raise SystemExit("".join(delta))
            print("ok", name, len(actual.splitlines()), "lines")


if __name__ == "__main__":
    main()
