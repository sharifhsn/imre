"""Reproduce the pre-rewrite footprint using only a Git object and Python."""
import argparse
from collections import Counter
import io
import json
from pathlib import Path
import subprocess


REFERENCE = "c74d7a312d57e556293d51c8844caca1968f6b7a"
ROOT = Path(__file__).resolve().parents[2]
PATTERNS = ("ExprKind::", "Builtin::", "Statement::", "Type::", "GlobalGet(", "WordField(")


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def inventory(ref):
    counts = Counter()
    paths = {}
    for line in git("ls-tree", "-rz", ref).split(b"\0"):
        if not line:
            continue
        header, path = line.split(b"\t", 1)
        parts = path.decode().split("/")
        if parts[0] in {"tests", "benchmarks", "docs"}:
            counts[parts[0]] += 1
        if parts[0] == "crates" and len(parts) > 3 and parts[2] == "src" and path.endswith(b".rs"):
            paths[path.decode()] = header.split()[-1].decode()
    stream = io.BytesIO(subprocess.check_output(
        ["git", "cat-file", "--batch"], cwd=ROOT,
        input="".join(f"{oid}\n" for oid in paths.values()).encode(),
    ))
    crates = {}
    surface = {}
    for path, oid in paths.items():
        actual, kind, length = stream.readline().split()
        if actual.decode() != oid or kind != b"blob":
            raise ValueError(path)
        code = stream.read(int(length)).decode()
        if stream.read(1) != b"\n":
            raise ValueError("incomplete Git stream")
        crate = path.split("/")[1]
        crates.setdefault(crate, {})[path] = len(code.splitlines())
        if crate == "imre-compiler":
            for token in PATTERNS:
                count = code.count(token)
                row = surface.setdefault(token, {"files": 0, "occurrences": 0})
                row["files"] += int(bool(count))
                row["occurrences"] += count
    output = {"revision": ref, "assets": dict(counts), "source": {}, "old_ir_tokens": surface}
    for crate, files in sorted(crates.items()):
        largest = sorted(files.items(), key=lambda x: (-x[1], x[0]))[:5]
        output["source"][crate] = {"rust_files": len(files), "lines": sum(files.values()),
                                   "largest": dict(largest)}
    return output


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("revision", default=REFERENCE, nargs="?")
    commit = git("rev-parse", "--verify", "--end-of-options",
                 parser.parse_args().revision + "^{commit}").decode().strip()
    print(json.dumps(inventory(commit), indent=2))
