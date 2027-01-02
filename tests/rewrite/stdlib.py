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


def ast_walk():
    yield from r'''
import ast
def visit(node):
    print(type(node).__name__)
    for k,v in ast.iter_fields(node):
        if isinstance(v,ast.AST):
            print(k,type(v).__name__)
        elif isinstance(v,list):
            print(k,len(v))
            for item in v:
                if not isinstance(item,ast.AST): print(item)
        else:
            print(k,type(v).__name__,repr(v))
    for sub in ast.iter_child_nodes(node):
        visit(sub)
tree = ast.parse("x={**other,'a':True}\nif 1: pass\nimport os\nclass X(A):\n def f(self, arg=1, *, y: int):\n  global a,b\n  return (yield from x)\na=1j\nx = b'ab'\n...\n'🐾'\nif True:v=1 # type: int",type_comments=True)
visit(tree)
import ast
tree=ast.parse("pass\nx=1")
for name in tree.body[1]._fields:
    print(name,hasattr(tree.body[0],name),type(getattr(tree.body[0],name,"missing")).__name__)
    try:
        print(type(getattr(tree.body[0],name)).__name__)
    except AttributeError as e:
        print(str(e))
import ast
for node in ast.parse("x=1\nimport os\npass\nif x: y=1\nraise X").body:
    for name in sorted(node._fields):
        value=getattr(node,name)
        print(name,type(value).__name__)
'''.splitlines()


def ast_edits():
    yield from r'''
import ast
node=ast.parse("u'hi'\nx = 1 # type: int\npass", type_comments=True)
for s in node.body:
    if isinstance(s,ast.Expr):
        c=s.value
        if isinstance(c,ast.Constant):
            alias=c
            old=c.kind
            c.kind=None
            print(alias.kind, old)
            alias.kind='🐍'
            print(c.kind,old)
            del c.kind
            print(alias.kind)
            try:
                del c.kind
            except AttributeError:
                print("already deleted")
            c.kind=old
            print(alias.kind)
    if isinstance(s,ast.Assign):
        print(s.type_comment)
        setattr(s,"type_comment",None)
        print(s.type_comment)
        for k,v in ast.iter_fields(s):
            if isinstance(v,str) or v is None:
                print(k, v)
for x in ast.parse("y=1 # type: ignore[call-arg]",type_comments=True).type_ignores:
    x.lineno=31
    print(x.lineno, x.tag)
'''.splitlines()


def ast_literals():
    yield from r'''
import ast
for node in ast.parse('1\n2j\nTrue\nNone\n...\n"á"\nb"\\x00"\n18446744073709551615\n18446744073709551616\n1234567890123456789012345678901234567890').body:
    if isinstance(node,ast.Expr):
        x=node.value
        if isinstance(x,ast.Constant):
            v=x.value
            print(v,type(v).__name__,x.kind)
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
    yield from r'''
import ast
def visit(node):
    print(type(node).__name__)
    for k,v in ast.iter_fields(node):
        if isinstance(v,ast.AST):
            print(k,type(v).__name__)
        elif isinstance(v,list):
            print(k,len(v))
            for item in v:
                if not isinstance(item,ast.AST): print(item)
        else:
            print(k,type(v).__name__,repr(v))
    for sub in ast.iter_child_nodes(node):
        visit(sub)
'''.splitlines()
    yield "def inspect(source):"
    yield "    tree = ast.parse(source, type_comments=True)"
    yield "    print(type(tree).__name__, len(tree.body), len(tree.type_ignores))"
    yield "    for x in tree.body:"
    yield "        print(type(x).__name__, x.lineno, x.col_offset, x.end_lineno, x.end_col_offset)"
    yield "    visit(tree)"
    for path in sorted(paths):
        yield f"inspect({path.read_text(encoding='utf-8')!r})"


CASES = {
    "ast-metadata": ast_metadata,
    "ast-parse": ast_parse,
    "ast-flags": ast_flags,
    "ast-fields": ast_fields,
    "ast-walk": ast_walk,
    "ast-literals": ast_literals,
    "ast-edits": ast_edits,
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
            if name == "ast-literals" and opts.int_overflow == "wrap64":
                # Parsing the source still sees the original decimal digits.
                # The opt-in policy narrows only the materialized integer.
                def reference(line):
                    if line.endswith(b" int None"):
                        n = int(line.split()[0])
                        return b"%d int None" % ((n + 2**63) % 2**64 - 2**63)
                    return line

                expected = b"".join(reference(row) + b"\n" for row in expected.splitlines())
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
