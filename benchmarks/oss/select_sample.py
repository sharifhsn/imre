"""Reproduce the independent sample from pinned Git repositories without running source."""

import argparse
import ast
import hashlib
import re
import subprocess
import sys
import tomllib
from pathlib import Path

SKIP = {
    "3rdparty",
    "example",
    "examples",
    "extern",
    "external",
    "fixtures",
    "samples",
    "test",
    "testdata",
    "testing",
    "tests",
    "third_party",
    "thirdparty",
    "unittests",
    "vendor",
    "vendored",
}


def candidates(repo, revision):
    files = subprocess.check_output(
        ["git", "ls-tree", "-rz", revision], cwd=repo
    ).split(b"\0")
    paths = {}
    for entry in filter(None, files):
        metadata, path = entry.split(b"\t", 1)
        mode, _, blob = metadata.split()
        if mode not in (b"100644", b"100755"):
            continue
        if not re.fullmatch(rb"[\w./+-]+\.py", path):
            continue
        parts = path.decode().lower().split("/")
        if (
            SKIP.intersection(parts)
            or parts[-1].startswith("test_")
            or parts[-1].endswith("_test.py")
            or parts[-1] == "test.py"
        ):
            continue
        paths[path] = blob.decode()
    for path in sorted(paths, key=lambda path: hashlib.sha256(path).digest()):
        yield path.decode(), paths[path]


def script(source):
    if len(source) > 65536:
        return False
    try:
        tree = ast.parse(source)
        compile(tree, "<candidate>", "exec")
    except (SyntaxError, ValueError):
        return False
    guard = any(
        isinstance(stmt, ast.If) and ast.unparse(stmt.test) == "__name__ == '__main__'"
        for stmt in tree.body
    )
    if not guard and not (
        source.startswith(b"#!")
        and any(
            isinstance(stmt, (ast.For, ast.While))
            or isinstance(stmt, ast.Expr)
            and isinstance(stmt.value, ast.Call)
            for stmt in tree.body
        )
    ):
        return False
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            names = [alias.name for alias in node.names]
        elif isinstance(node, ast.ImportFrom):
            if node.level:
                return False
            names = [node.module]
        else:
            continue
        if any(name.split(".")[0] not in sys.stdlib_module_names for name in names):
            return False
    return True


def sample(checkouts, projects):
    selected = {key: {} for key in sorted(projects)}
    seen = set()
    remaining = {}
    for key in selected:
        name, revision = key.rsplit("/", 1)
        repo = checkouts / name
        remaining[key] = (repo, candidates(repo, revision))
    while remaining:
        for key, (repo, paths) in list(remaining.items()):
            for path, blob in paths:
                source = subprocess.check_output(
                    ["git", "cat-file", "blob", blob], cwd=repo
                )
                digest = hashlib.sha256(source).hexdigest()
                if digest not in seen and script(source):
                    selected[key][path] = digest
                    seen.add(digest)
                    if len(seen) == 100:
                        return selected
                    break
            else:
                del remaining[key]
    raise ValueError(f"Only {len(seen)} eligible scripts")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "checkouts", type=Path, help="Directory containing OWNER/REPO repositories"
    )
    args = parser.parse_args()
    path = Path(__file__).with_name("sample.toml")
    projects = tomllib.loads(path.read_text())["projects"]
    if sample(args.checkouts, projects) != projects:
        sys.exit("The 100-script sample differs from the recorded pins")
    print("Reproduced the 100-script sample")
