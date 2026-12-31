"""Compile Black's own parser entry points and compare every walked AST field."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import tokenize

import compare
import corpus


HERE = Path(__file__).resolve().parent
PARSING = "f31d3b1e14493d6e2ac362aae765c5515ba54a8cddfefbb03e6c210ba78f002e"
SHOW = """def show(source: str) -> None:
    try:
        root = parse_ast(source)
    except SyntaxError:
        print("!syntax")
        return
    for node in ast.walk(root):
        print("+", node.__class__.__name__)
        for name, value in ast.iter_fields(node):
            if isinstance(value, ast.AST):
                print(name, "node", value.__class__.__name__)
            elif isinstance(value, list):
                print(name, "list", len(value))
                for item in value:
                    if isinstance(item, ast.AST):
                        print("-", item.__class__.__name__)
                    else:
                        print(".", item.__class__.__name__, repr(item))
            else:
                print(name, value.__class__.__name__, repr(value))


show(sys.stdin.read())
"""


def prepare(wheels, *, stringify=False):
    with tempfile.TemporaryDirectory() as tmp:
        site = Path(tmp) / "site"
        compare.stage(wheels, site)
        path = site / "black/parsing.py"
        if corpus.digest(path) != PARSING:
            raise ValueError("unexpected parsing.py")
        lines = path.read_bytes().splitlines(keepends=True)
        if stringify:
            main = b"for line in stringify_ast(parse_ast(sys.stdin.read())): print(line)\n"
            return b"".join(lines[4:8] + lines[159:]) + main
        return b"".join(lines[4:8] + lines[159:193]) + SHOW.encode()


def read(cmd, src, label):
    proc = subprocess.run(cmd, input=src, capture_output=True, timeout=90)
    if proc.returncode or proc.stderr or not proc.stdout:
        raise ValueError(f"{label} {cmd[0]} status {proc.returncode} {proc.stderr[:1000]}")
    return proc.stdout


def compare_case(reader, program, label, src):
    expected = read([sys.executable, "-IB", reader], src, label)
    actual = read([program], src, label)
    if expected != actual:
        for i, (want, got) in enumerate(zip(expected.splitlines(), actual.splitlines())):
            if want != got:
                raise ValueError(f"{label} line {i+1} expected {want[:160]} got {got[:160]}")
        raise ValueError(f"{label} sizes {len(expected)} {len(actual)}")
    return actual


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--wheels", type=Path, required=True)
    write = ap.add_mutually_exclusive_group()
    write.add_argument("--prepare", type=Path, help="write the parser and field driver")
    write.add_argument("--prepare-stringifier", type=Path, help="write Black's parser and normalizer")
    ap.add_argument("--inputs", type=Path)
    ap.add_argument("--program", type=Path)
    ap.add_argument("--output", type=Path)
    args = ap.parse_args()
    if sys.version_info[:3] != (3, 14, 5):
        raise SystemExit("Use CPython 3.14.5 for the pinned comparison")
    if args.prepare_stringifier:
        args.prepare_stringifier.write_bytes(prepare(args.wheels, stringify=True))
        return
    source = prepare(args.wheels)
    if args.prepare:
        args.prepare.write_bytes(source)
        return
    if not all((args.inputs, args.program, args.output)):
        ap.error("specify --prepare or --inputs, --program and --output")
    pin = HERE / "inputs.json"
    projects = corpus.verify(args.inputs, pin)
    results = {
        "python": "3.14.5", "input_sha256": corpus.digest(pin),
        "wheels": compare.PINS, "source_sha256": hashlib.sha256(source).hexdigest(),
        "scope": "compiled parse_ast and field traversal", "cases": {},
    }
    program = args.program.resolve()
    with tempfile.TemporaryDirectory() as tmp:
        reader = Path(tmp) / "reader.py"
        reader.write_bytes(source)
        for test in ("pass", "π = b'abc'", "def f[T](a: T): return a", "x = (",
                     "x = 1  # type: int", "pass  # type: invalid", "x = 2 # type: ignore"):
            compare_case(reader, program, test, test.encode())
        for name, project in projects.items():
            digest = hashlib.sha256()
            records = 0
            for relative in sorted(project["files"]):
                with tokenize.open(args.inputs / name / relative) as stream:
                    src = stream.read().encode()
                data = compare_case(reader, program, relative, src)
                if data == b"!syntax\n":
                    raise ValueError(f"unexpected syntax error in {relative}")
                digest.update(hashlib.sha256(data).digest())
                records += data.count(b"\n")
            case = {
                "files": len(project["files"]), "lines": records, "sha256": digest.hexdigest(),
            }
            print(name, case, flush=True)
            results["cases"][name] = case
    args.output.write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
