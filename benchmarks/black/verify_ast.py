"""Check native syntax against Black's CPython trees on both sides of a safe format."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tokenize

import compare
import corpus
import verify_bridge

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "tests"))
import ast_differential


def load(path):
    with tokenize.open(path) as stream:
        return stream.read()


def check_tree(program, parsing, source, label, stringifier):
    root = parsing.parse_ast(source)
    expected = list(ast_differential.records(root))
    actual = subprocess.run(
        [program, "exec", "14", "1"], input=source.encode(),
        capture_output=True, timeout=60, check=True,
    ).stdout.decode("ascii").splitlines()
    if expected != actual:
        for i, (want, got) in enumerate(zip(expected, actual)):
            if want != got:
                raise ValueError(f"{label} at record {i} expected {want[:100]} got {got[:100]}")
        raise ValueError(f"{label} length mismatch {len(expected)} vs {len(actual)}")
    # Compare before stringify_ast performs in-place normalization.
    normalized = "\n".join(parsing.stringify_ast(root))
    if stringifier is not None:
        native = verify_bridge.read([stringifier], source.encode(), label)
        reference = normalized.encode() + b"\n"
        if reference != native:
            for pos, (left, right) in enumerate(zip(reference.splitlines(), native.splitlines())):
                if left != right:
                    raise ValueError(
                        f"{label} stringify_ast line {pos+1} expected {left[:100]} got {right[:100]}"
                    )
            raise ValueError(f"{label} normalization size {len(reference)} vs {len(native)}")
    return hashlib.sha256(normalized.encode()).digest(), len(expected)


def check_repo(work, root, inputs, reference, site, program, black, stringifier):
    tree = work / "project"
    for relative in inputs:
        output = tree / relative
        output.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(root / relative, output)
        output.chmod(0o644)
    config = work / "pyproject.toml"
    config.write_bytes(b"[tool.black]\nline-length = 88\n")
    env = compare.environment(work)
    env["PYTHONPATH"] = str(site)
    base = [
        sys.executable, "-BSP", site / "black/__main__.py", "--quiet", "--no-cache",
        "--workers", "1", "--safe", "--config", config,
    ]
    compare.run([*base, *sorted(inputs)], tree, env)
    if compare.files(tree) != reference:
        raise ValueError(f"{root.name} differs from the pinned Black result")
    compare.run([*base, "--check", *sorted(inputs)], tree, env)
    if compare.files(tree) != reference:
        raise ValueError(f"{root.name} changed during --check")
    total = edits = 0
    normalized = hashlib.sha256()
    for path in sorted(inputs):
        src, dst = load(root / path), load(tree / path)
        black.assert_equivalent(src, dst)
        before, n = check_tree(program, black.parsing, src, path + " before", stringifier)
        after, m = check_tree(program, black.parsing, dst, path + " after", stringifier)
        if before != after:
            raise ValueError(f"{path} normalized trees differ")
        normalized.update(before)
        total += n + m
        edits += int(inputs[path]["sha256"] != reference[path]["sha256"])
    return {
        "files": len(inputs), "changed": edits, "matching_records": total,
        "normalized_sha256": normalized.hexdigest(),
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--inputs", type=Path, required=True)
    ap.add_argument("--wheels", type=Path, required=True)
    ap.add_argument("--program", type=Path, required=True)
    ap.add_argument("--stringifier", type=Path, help="also verify compiled Black normalization")
    ap.add_argument("--output", type=Path, required=True)
    args = ap.parse_args()
    if sys.version_info[:3] != (3, 14, 5):
        raise SystemExit("Use CPython 3.14.5 for the pinned comparison")
    pin = HERE / "inputs.json"
    projects = corpus.verify(args.inputs, pin)
    reference = json.loads((HERE / "python.json").read_bytes())
    if reference["wheels"] != compare.PINS:
        raise ValueError("Black wheel manifest changed")
    results = {
        "python": "3.14.5", "input_sha256": corpus.digest(pin),
        "wheels": compare.PINS, "scope": "native parser and CPython Black",
        "cases": {},
    }
    stringifier = args.stringifier.resolve() if args.stringifier else None
    if stringifier is not None:
        source = verify_bridge.prepare(args.wheels, stringify=True)
        results["scope"] = "native parser, CPython Black and compiled parse_ast + stringify_ast"
        results["stringifier_sha256"] = hashlib.sha256(source).hexdigest()
    with tempfile.TemporaryDirectory() as base:
        work = Path(base)
        site = work / "site"
        compare.stage(args.wheels, site)
        sys.path.insert(0, str(site))
        import black
        import black.parsing

        if not Path(black.__file__).resolve().is_relative_to(site):
            raise ValueError("Black must come from the checked wheel")
        for name, project in projects.items():
            expected = reference["cases"][name]["outputs"]["cpython"]
            outcome = check_repo(
                work / name, args.inputs / name, project["files"], expected,
                site, args.program.resolve(), black, stringifier,
            )
            print(name, outcome, flush=True)
            results["cases"][name] = outcome
        first, _ = check_tree(args.program.resolve(), black.parsing, "x = 1", "control A", stringifier)
        second, _ = check_tree(args.program.resolve(), black.parsing, "x = 2", "control B", stringifier)
        if first == second:
            raise ValueError("failed to distinguish a changed literal")
    args.output.write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
