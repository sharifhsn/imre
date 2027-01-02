"""Compare a native slice of Black with installed Black's AST visitor.

Only the five definitions under test and a small input loop enter Imre.
The reference imports the installed package, including its dependencies.
This cannot establish formatter, parser fallback or package compatibility.
"""

import argparse
import ast
import hashlib
import inspect
import subprocess
import sys
import sysconfig
import tempfile
from pathlib import Path

FUNCTIONS = (
    "_normalize",
    "stringify_ast",
    "_stringify_ast_with_new_parent",
    "_stringify_ast",
    "_unwrap_tuples",
)

FIXTURES = (
    "u'x'\ndel (a,b)\nx=1",
    "def f(x):\n    '''Hello\n    World!'''\n    return {**x, 4:None}",
    "del ((x,y),z)\npass # type: ignore",
    "a = 1 # type: int  \n",
    "print(1j, ..., 0.125, True, b'\\x00', '🦔')",
)


def run():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--black", required=True, type=Path, help="pure-Python site directory")
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--ubsan", action="store_true")
    parser.add_argument("--opt-level", choices="0123", default="3")
    parser.add_argument("--source", action="append", type=Path, default=[])
    opts = parser.parse_args()
    if sys.version_info[:2] != (3, 14):
        parser.error("use CPython 3.14 with deferred annotations")
    sys.path.insert(0, str(opts.black.resolve()))
    import black
    from black import parsing

    if Path(parsing.__file__).resolve() != (opts.black / "black/parsing.py").resolve():
        parser.error("the supplied site must provide black/parsing.py")
    definitions = "\n".join(inspect.getsource(getattr(parsing, name)) for name in FUNCTIONS)
    inputs = [(f"fixture-{i}", s) for i, s in enumerate(FIXTURES)]
    inputs.extend((p.name, p.read_text(encoding="utf-8")) for p in sorted(opts.source))
    digest = hashlib.sha256()
    with tempfile.TemporaryDirectory() as directory:
        source = Path(directory) / "visitor.py"
        target = source.with_suffix("")
        output = source.with_suffix(".out")
        with source.open("w", encoding="utf-8") as f:
            print("import ast", definitions, sep="\n", file=f)
            print("def visit(source):", file=f)
            print("    tree = ast.parse(source, type_comments=True)", file=f)
            print(r'    print("\n".join(stringify_ast(tree)))', file=f)
            for _, code in inputs:
                print(f"visit({code!r})", file=f)
        cmd = [
            opts.compiler.resolve(), "build", source, "-o", target,
            "--stdlib", sysconfig.get_path("stdlib"), "--clang", opts.clang,
            "--opt-level", opts.opt_level,
        ]
        if opts.ubsan:
            cmd.append("--ubsan")
        subprocess.run(cmd, check=True, timeout=120)
        with output.open("wb") as f:
            subprocess.run([target], stdout=f, check=True, timeout=120)
        lines = 0
        with output.open("rb") as f:
            for name, code in inputs:
                tree = ast.parse(code, type_comments=True)
                for i, row in enumerate(parsing.stringify_ast(tree), 1):
                    expected = (row + "\n").encode()
                    actual = f.readline()
                    if expected != actual:
                        raise SystemExit(
                            f"{name} row {i} mismatch\n"
                            f"Black {expected[:256]!r}\nImre  {actual[:256]!r}"
                        )
                    digest.update(actual)
                    lines += 1
            if f.read(1):
                raise SystemExit("unexpected additional output")
    print(f"ok Black {black.__version__} visitor, {len(inputs)} inputs, {lines} lines")
    print("sha256", digest.hexdigest())


if __name__ == "__main__":
    run()
