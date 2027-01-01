"""Index and recover the original Rust unit tests, including their local helpers.

Use the immutable reference tree instead of inferring old tests from the
replacement compiler's module structure. No reference code is compiled or
linked into the new product by this tool.
"""
import argparse
import hashlib
import io
import json
from pathlib import Path
import re
import subprocess

REV = "c74d7a312d57e556293d51c8844caca1968f6b7a"
PREFIX = "crates/imre-compiler/src"
ROOT = Path(__file__).resolve().parents[2]
INDEX = Path(__file__).with_name("units.json")


def git(*args, data=None):
    return subprocess.check_output(["git", *args], cwd=ROOT, input=data)


def files():
    paths = {}
    for item in git("ls-tree", "-rz", REV, "--", PREFIX).split(b"\0"):
        if item.endswith(b".rs"):
            head, path = item.split(b"\t", 1)
            paths[path.decode()] = head.split()[-1]
    stream = io.BytesIO(git("cat-file", "--batch", data=b"".join(x + b"\n" for x in paths.values())))
    for path, oid in paths.items():
        actual, kind, length = stream.readline().split()
        if actual != oid or kind != b"blob":
            raise ValueError(path)
        raw = stream.read(int(length))
        if stream.read(1) != b"\n":
            raise ValueError("incomplete Git stream")
        if b"#[test]" in raw:
            yield path, raw


def inventory():
    for path, raw in files():
        text = raw.decode()
        tests = []
        for marker in re.finditer(r"#\[test\]", text):
            line = text.count("\n", 0, marker.start()) + 1
            name = re.search(r"\bfn\s+(\w+)", text[marker.end():])
            tests.append(f"{line} {name[1] if name else '?'}")
        yield {"path": path, "sha256": hashlib.sha256(raw).hexdigest(), "tests": tests}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export", type=Path, help="create a new directory with original sources")
    parser.add_argument("--index", action="store_true", help="print the reference inventory")
    args = parser.parse_args()
    reference = {"commit": REV, "sources": list(inventory())}
    if args.index:
        print(json.dumps(reference, indent=2))
        return
    if reference != json.loads(INDEX.read_text()):
        raise ValueError("reference units disagree with checked-in expectations")
    if args.export:
        args.export.mkdir()
        for path, raw in files():
            destination = args.export / path
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_bytes(raw)
    print(sum(len(f["tests"]) for f in reference["sources"]), "test markers verified in",
          len(reference["sources"]), "reference files")


if __name__ == "__main__":
    main()
