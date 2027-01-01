"""Compare every token and source coordinate with unmodified pytokens on CPython."""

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
DRIVER = """import sys

import pytokens

for token in pytokens.tokenize(sys.stdin.read()):
    print(
        token.type,
        token.start_index,
        token.end_index,
        token.start_line,
        token.start_col,
        token.end_line,
        token.end_col,
    )
"""
SOURCE = "607e9949e95d3ed9a52572eb3a1558718bfb12e71c1c909e4232e5be32f46ea5"


def native_driver(iterator):
    if iterator:
        return DRIVER.replace(
            "pytokens.tokenize(sys.stdin.read())",
            "pytokens.TokenIterator(sys.stdin.read(), True)",
        )
    return DRIVER


def check(program, name, source, expected):
    result = subprocess.run([program], input=source.encode(), capture_output=True, timeout=120)
    if result.returncode or result.stderr:
        raise RuntimeError(f"{name} exited {result.returncode} with {result.stderr[:500]!r}")
    if result.stdout != expected:
        actual = result.stdout.splitlines(keepends=True)
        reference = expected.splitlines(keepends=True)
        index = next(
            (i for i, (a, b) in enumerate(zip(reference, actual)) if a != b),
            min(len(reference), len(actual)),
        )
        raise AssertionError(
            f"{name}, token {index + 1}, CPython {reference[index:index+1]!r}, "
            f"Imre {actual[index:index+1]!r}"
        )


def reference(source, pytokens):
    return b"".join(
        (
            f"{t.type} {t.start_index} {t.end_index} "
            f"{t.start_line} {t.start_col} {t.end_line} {t.end_col}\n"
        ).encode()
        for t in pytokens.tokenize(source)
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wheels", type=Path, required=True)
    parser.add_argument("--prepare", type=Path, help="write driver.py and unpack pinned wheels")
    parser.add_argument("--iterator", action="store_true", help="test the constructor directly")
    parser.add_argument("--inputs", type=Path)
    parser.add_argument("--program", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if sys.version_info[:3] != (3, 14, 5):
        parser.error("use CPython 3.14.5 for this comparison")
    driver = native_driver(args.iterator).encode()
    if args.prepare:
        args.prepare.mkdir(parents=True)
        compare.stage(args.wheels, args.prepare / "site")
        (args.prepare / "driver.py").write_bytes(driver)
        return
    if not all((args.inputs, args.program, args.output)):
        parser.error("specify --prepare or --inputs, --program and --output")
    pin = HERE / "inputs.json"
    projects = corpus.verify(args.inputs, pin)
    report = {
        "python": "3.14.5",
        "input_sha256": corpus.digest(pin),
        "wheels": compare.PINS,
        "pytokens_sha256": SOURCE,
        "driver_sha256": hashlib.sha256(driver).hexdigest(),
        "entry": "TokenIterator" if args.iterator else "tokenize",
        "cases": {},
    }
    with tempfile.TemporaryDirectory() as tmp:
        site = Path(tmp) / "site"
        compare.stage(args.wheels, site)
        sys.path.insert(0, str(site))
        import pytokens

        module = (site / "pytokens" / "__init__.py").resolve()
        if Path(pytokens.__file__).resolve() != module or corpus.digest(module) != SOURCE:
            raise ValueError("expected the pinned pure Python module")
        program = args.program.resolve(strict=True)
        for name, project in projects.items():
            digest = hashlib.sha256()
            count = 0
            for relative in sorted(project["files"]):
                with tokenize.open(args.inputs / name / relative) as stream:
                    source = stream.read()
                expected = reference(source, pytokens)
                check(program, f"{name}/{relative}", source, expected)
                digest.update(hashlib.sha256(expected).digest())
                count += expected.count(b"\n")
            case = {
                "files": len(project["files"]),
                "tokens": count,
                "sha256": digest.hexdigest(),
            }
            report["cases"][name] = case
            print(name, case, flush=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
