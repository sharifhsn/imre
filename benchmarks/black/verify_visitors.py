"""Compile the two unmodified syntax visitors from the pinned Black wheel."""

import argparse
import hashlib
import json
import sys
import tempfile
from pathlib import Path

import compare
import corpus
from verify_bridge import read

MODULE = "ccc528ed0abe14e185fd3b42da408ca6bd5512ef95097e3352f73f281de37920"
DRIVER = """
def inspect_source(src: str) -> None:
    root = ast.parse(src)
    cells = CellMagicFinder()
    cells.visit(root)
    cell = cells.cell_magic
    if cell is not None:
        print("cell", repr(cell.header), repr(cell.body))
    else:
        print("no cell")
    commands = MagicFinder()
    commands.visit(root)
    for line, entries in commands.magics.items():
        for entry in entries:
            print(line, entry.col_offset, repr(entry.magic))


inspect_source(sys.stdin.read())
"""
CASES = {
    "empty": "",
    "ordinary": "def f(x):\n    return x + 1\n",
    "cell": "get_ipython().run_cell_magic('time', '', 'f()')",
    "nested": "def f():\n    get_ipython().run_cell_magic('cmd', 'π', 'a\\nb')",
    "wrong_receiver": "factory().run_cell_magic('cmd', '', '42')",
    "non_string": "get_ipython().run_cell_magic('cmd', '', 42)",
    "keyword": "get_ipython().system(cmd='true')",
    "missing": "get_ipython().getoutput()",
    "unpack": "get_ipython().system(*args)",
    "line": "get_ipython().run_line_magic('time', 'foo()')",
    "query": "get_ipython().run_line_magic('pinfo', 'name')",
    "double_query": "get_ipython().run_line_magic('pinfo2', 'f')",
    "bare": "get_ipython().run_line_magic('ls', '')",
    "shell": "get_ipython().system('ls')",
    "output": "get_ipython().getoutput('ls')",
    "assignment": "x = get_ipython().getoutput('ls')",
    "annotated": "π: str = get_ipython().getoutput('wc -c')",
    "uninitialized": "x: str",
    "several": "α = get_ipython().getoutput('a'); get_ipython().system('b')",
    "block": (
        "if x:\n    files = get_ipython().getoutput('ls')\n"
        "    info = get_ipython().run_line_magic('env', 'HOME')\n"
        "else:\n    get_ipython().system('true')"
    ),
}


def prepare(wheels):
    with tempfile.TemporaryDirectory() as temp:
        site = Path(temp) / "site"
        compare.stage(wheels, site)
        module = site / "black" / "handle_ipynb_magics.py"
        if corpus.digest(module) != MODULE:
            raise ValueError("unexpected Black notebook source")
        lines = module.read_bytes().splitlines(keepends=True)
        imports = lines[2:5] + [lines[11], b"import sys\n\n\n"]
        return b"".join(imports + lines[361:]) + DRIVER.encode()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wheels", required=True, type=Path)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--prepare", type=Path)
    mode.add_argument("--program", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if sys.version_info[:3] != (3, 14, 5):
        raise SystemExit("Use CPython 3.14.5 for the pinned comparison")
    source = prepare(args.wheels)
    if args.prepare:
        args.prepare.write_bytes(source)
        return
    if not args.output:
        parser.error("--program requires --output")
    report = {
        "python": "3.14.5",
        "module_sha256": MODULE,
        "driver_sha256": hashlib.sha256(source).hexdigest(),
        "cases": {},
    }
    with tempfile.TemporaryDirectory() as temp:
        program = Path(temp) / "visitors.py"
        program.write_bytes(source)
        for name, text in CASES.items():
            data = text.encode()
            expected = read([sys.executable, "-IB", program], data, name)
            actual = read([args.program.resolve()], data, name)
            if actual != expected:
                raise ValueError(f"{name} expected {expected!r}, got {actual!r}")
            report["cases"][name] = {"source": text, "output": expected.decode()}
            print(name, "matched", flush=True)
    args.output.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    main()
