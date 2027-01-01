"""Compare Black's project discovery functions with the installed wheel on CPython."""

import argparse
import ast
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

import compare
import corpus

HERE = Path(__file__).resolve().parent
SOURCE = "b8dddf125248337a171177bd371070f7a44fd19635d9d972bf20a8849a3bea0a"
FUNCTIONS = ("_load_toml", "_cached_resolve", "find_project_root", "_find_project_root_cached")
CONFIGS = {
    "black": "bc11afd4ba3dd699f2d1420e7027db74d3e9e645ff84b8e243a85d351d449cd4",
    "ruff": "a410a024477f9a0ab32d8fb740a63d4d6fb7b4fa9688d5cca0b6c4dae5e9cb74",
    "uv": "04627c461f5f75d2d79d603decd78535f41ddf22f00f7713b3452a7b65894c7e",
}
PRELUDE = """import os, sys, tomllib
from pathlib import Path
from collections.abc import Sequence
from typing import Any
from functools import lru_cache
"""
CALLS = """root, reason = find_project_root([Path.cwd()])
print(root, reason)
root, reason = find_project_root(["."])
print(root, reason)
root, reason = find_project_root(["-", Path.cwd()], "source.py")
print(root, reason)
root, reason = find_project_root(["nested/example.py", "source.py"])
print(root, reason)
root, reason = find_project_root([])
print(root, reason)
"""
REFERENCE = """import sys
from pathlib import Path

sys.path.insert(0, sys.argv[1])
import black.files
from black.files import find_project_root

if Path(black.files.__file__).resolve() != Path(sys.argv[1]) / "black/files.py":
    raise RuntimeError("expected the pinned Black wheel")
""" + CALLS


def extract(site: Path) -> str:
    path = site / "black" / "files.py"
    if corpus.digest(path) != SOURCE:
        raise ValueError("unexpected black/files.py")
    source = path.read_text(encoding="utf-8")
    lines = source.splitlines(keepends=True)
    definitions = {}
    for node in ast.parse(source).body:
        if isinstance(node, ast.FunctionDef) and node.name in FUNCTIONS:
            start = min(x.lineno for x in [node, *node.decorator_list]) - 1
            definitions[node.name] = "".join(lines[start : node.end_lineno])
    return "\n".join([PRELUDE, *(definitions[name] for name in FUNCTIONS), CALLS])


def layouts(inputs, projects, work):
    # Recreate the pinned source directories without depending on a checkout's
    # Git metadata or incidental configuration above the original checkout.
    for name, project in projects.items():
        directory = work / name
        for file in project["files"]:
            dest = directory / file
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(inputs / name / file, dest)
        if name in CONFIGS:
            config = inputs / name / "pyproject.toml"
            if corpus.digest(config) != CONFIGS[name]:
                raise ValueError(f"unexpected {config}")
            shutil.copyfile(config, directory / "pyproject.toml")
        for folder in project["paths"]:
            yield f"{name}/{folder}", directory / folder

    for name, markers in {
        "no-marker": {},
        "git-directory": {".git": None},
        "git-file": {".git": "gitdir: elsewhere"},
        "mercurial": {".hg": None},
        "ancestor": {"pyproject.toml": "[tool.black]", "one/pyproject.toml": "[tool]"},
        "invalid-config": {"pyproject.toml": "[tool.black"},
        "other-tool": {"pyproject.toml": "[tool.elsewhere]"},
        "nested": {".git": None, "one/pyproject.toml": "[tool.black]"},
    }.items():
        directory = work / name
        cwd = directory / "one" / "two"
        cwd.mkdir(parents=True)
        for filename, content in markers.items():
            marker = directory / filename
            if content is None:
                marker.mkdir()
            else:
                marker.write_text(content, encoding="utf-8")
        yield name, cwd


def run(command, cwd):
    result = subprocess.run(command, capture_output=True, cwd=cwd, timeout=60)
    if result.returncode or result.stderr:
        raise RuntimeError((command[0], cwd, result.returncode, result.stderr[:1500]))
    return result.stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wheels", type=Path, required=True)
    parser.add_argument("--prepare", type=Path)
    parser.add_argument("--inputs", type=Path)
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
    if not all((args.inputs, args.program, args.output)):
        parser.error("specify --prepare or --inputs, --program and --output")

    pin = HERE / "inputs.json"
    projects = corpus.verify(args.inputs, pin)
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        site = work / "site"
        compare.stage(args.wheels, site)
        report = {
            "python": "3.14.5",
            "input_sha256": corpus.digest(pin),
            "wheels": compare.PINS,
            "files_py_sha256": SOURCE,
            "configs": CONFIGS,
            "functions": FUNCTIONS,
            "driver_sha256": hashlib.sha256(extract(site).encode()).hexdigest(),
            "cases": {},
        }
        for name, cwd in layouts(args.inputs, projects, work):
            expected = run([sys.executable, "-ISB", "-c", REFERENCE, site], cwd)
            actual = run([args.program.resolve()], cwd)
            if actual != expected or len(expected.splitlines()) != CALLS.count("print("):
                raise AssertionError((name, expected, actual))
            rows = expected.decode().replace(str(work) + "/", "").splitlines()
            if name == "no-marker" and any(row != "/ file system root" for row in rows):
                raise RuntimeError("run under a temporary directory without ancestor markers")
            report["cases"][name] = rows
            print(name, rows[0], len(rows), flush=True)
        args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
