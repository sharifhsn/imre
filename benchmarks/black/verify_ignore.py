"""Check Black's ignore decisions using its pinned Pathspec dependency."""

import argparse
import ast
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

import compare
import corpus
import verify_roots

HERE = Path(__file__).resolve().parent
FUNCTION = "_path_is_ignored"
IMPORTS = """import sys
from pathlib import Path
from pathspec import GitIgnoreSpec
"""
CASES = """root = Path.cwd()
outer = GitIgnoreSpec.from_lines([
    "# comment", "build/", "*.pyc", "/src/black/**", "!src/black/files.py",
    "**/test_*.py", "scripts/*-*.py", "Lib/asyncio/[st]*.py", "café/**",
    "src/模块.py", "cache/", "!cache/keep", r"\\#keep", r"\\!literal",
])
nested = GitIgnoreSpec.from_lines(["**/__init__.py", "*.toml", "!pyproject.toml"])
rules = {root: outer, root / "src": nested}
for name in sys.stdin.read().splitlines():
    print(_path_is_ignored(name, root, rules, False),
          _path_is_ignored(name, root, rules, True))
"""
EDGES = (
    "build", "build/x", "nested/build/x", "src/black/files.py",
    "other/src/black/foo", "src/package/__init__.py", "src/module.toml",
    "src/pyproject.toml", "other/module.toml", "other/__init__.py",
    "here/test_sample.py", "café/a.py", "src/模块.py", "cache", "cache/keep",
    "dist/🐍.pyc", "#keep", "!literal", "src/black/a.py", "black/files.py",
)


def extract(site):
    path = site / "black/files.py"
    if corpus.digest(path) != verify_roots.SOURCE:
        raise ValueError("unexpected black/files.py")
    source = path.read_text(encoding="utf-8")
    node, = (n for n in ast.parse(source).body
             if isinstance(n, ast.FunctionDef) and n.name == FUNCTION)
    return IMPORTS + "\n" + ast.get_source_segment(source, node) + "\n\n" + CASES


def run(command, cases, cwd):
    result = subprocess.run(command, input=cases, cwd=cwd, capture_output=True, timeout=60)
    if result.returncode or result.stderr:
        raise RuntimeError((command, result.returncode, result.stderr))
    rows = result.stdout.splitlines()
    if b"\n".join(rows) + b"\n" != result.stdout:
        raise AssertionError("expected one newline-terminated row per path")
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wheels", type=Path, required=True)
    parser.add_argument("--prepare", type=Path)
    parser.add_argument("--program", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if sys.version_info[:3] != (3, 14, 5):
        parser.error("use CPython 3.14.5")
    if args.prepare:
        args.prepare.mkdir(parents=True)
        site = args.prepare / "site"
        compare.stage(args.wheels, site)
        (args.prepare / "driver.py").write_text(extract(site), encoding="utf-8")
        return
    if not args.program or not args.output:
        parser.error("supply --program and --output or --prepare")
    pin = HERE / "inputs.json"
    projects = json.loads(pin.read_bytes())
    sets = {name: sorted(project["files"]) for name, project in projects.items()}
    sets["edges"] = list(EDGES)
    names = [path for paths in sets.values() for path in paths]
    cases = "".join(name + "\n" for name in names).encode()
    with tempfile.TemporaryDirectory(prefix="ignore-") as tmp:
        work = Path(tmp)
        site = work / "site"
        compare.stage(args.wheels, site)
        # CPython imports the installed wheel, independently of extraction.
        reference = ("import sys\nsys.path.insert(0, sys.argv[1])\n"
                     "from black.files import _path_is_ignored\n" + IMPORTS + CASES)
        expected = run([sys.executable, "-ISB", "-c", reference, site], cases, work)
        actual = run([args.program.resolve()], cases, work)
        if len(expected) != len(names) or len(actual) != len(names):
            raise AssertionError((len(names), len(expected), len(actual)))
        for path, want, got in zip(names, expected, actual, strict=True):
            if got != want:
                raise AssertionError((path, want, got))
        if set(expected) != {b"False False", b"True True", b"False True"}:
            raise AssertionError("missing directory or file coverage")
        report = {
            "python": "3.14.5",
            "wheels": compare.PINS,
            "files_py_sha256": verify_roots.SOURCE,
            "driver_sha256": hashlib.sha256(extract(site).encode()).hexdigest(),
            "input_sha256": corpus.digest(pin),
            "names_sha256": hashlib.sha256(cases).hexdigest(),
            "output_sha256": hashlib.sha256(b"\n".join(expected) + b"\n").hexdigest(),
            "cases": {k: len(v) for k, v in sets.items()},
            "decisions": len(names) * 2,
        }
        args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"Matched {report['decisions']} decisions on {len(names)} names")


if __name__ == "__main__":
    main()
