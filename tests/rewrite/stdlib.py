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


CASES = {"ast-metadata": ast_metadata}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--case", action="append", choices=CASES)
    parser.add_argument("--opt-level", choices="0123", default="3")
    parser.add_argument("--ubsan", action="store_true")
    opts = parser.parse_args()
    if sys.version_info[:2] != (3, 14):
        parser.error("use CPython 3.14 as the target reference")
    with tempfile.TemporaryDirectory() as tmp:
        for name in opts.case or CASES:
            source = Path(tmp) / f"{name}.py"
            source.write_text("\n".join(CASES[name]()) + "\n", encoding="utf-8")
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
