"""Verify and repeat the source screen used by the generalization audit."""

import argparse
import ast
from collections import Counter, defaultdict
from hashlib import sha1
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from real_cli import WHEELS, verified

BEFORE = "ab39bb1093f2ff96ecbe21c2735812fdb8c917c6"
AUDITED = "f676baf9fe1a2e7ca3d0637a1569d6a2313b2040"
MANIFEST = Path(__file__).resolve().parents[1] / "docs/generalization/coverage.tsv"
MARKERS = re.compile(
    r"click|black|blib2to3|pytree|pygram|termui|_textwrap|_compat|pyink", re.I
)
QUOTED = re.compile(r'"([A-Za-z_][A-Za-z_0-9]*)"')


def git(*args):
    env = os.environ | {"GIT_NO_LAZY_FETCH": "1"}
    return subprocess.check_output(["git", *args], env=env, cwd=MANIFEST.parents[2])


def tree(commit):
    paths = {}
    for item in git("ls-tree", "-r", "-z", commit, "--", "crates").split(b"\0"):
        if item:
            entry, path = item.decode().split("\t", 1)
            mode, kind, blob = entry.split()
            assert kind == "blob" and mode in {"100644", "100755"}
            paths[path] = blob
    return paths


def checked_blob(oid, data):
    header = b"blob " + str(len(data)).encode() + b"\0"
    assert sha1(header + data).hexdigest() == oid, oid
    return data.decode().split("\n")


def names(wheels):
    names = {"definitions": set(), "assigned_or_parameter": set(), "modules": set()}
    files = 0
    for key in ("click-8.5.1", "black-26.12.0"):
        wheel = wheels / (key + "-py3-none-any.whl")
        verified(wheel, WHEELS[key])
        with ZipFile(wheel) as archive:
            for path in sorted(archive.namelist()):
                if not path.startswith(
                    ("click/", "black/", "blib2to3/")
                ) or not path.endswith(".py"):
                    continue
                names["modules"].add(Path(path).stem)
                files += 1
                for n in ast.walk(ast.parse(archive.read(path), filename=path)):
                    if isinstance(
                        n, (ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)
                    ):
                        names["definitions"].add(n.name)
                    elif isinstance(n, ast.arg):
                        names["assigned_or_parameter"].add(n.arg)
                    elif isinstance(n, (ast.Name, ast.Attribute)) and isinstance(
                        n.ctx, ast.Store
                    ):
                        names["assigned_or_parameter"].add(
                            n.id if isinstance(n, ast.Name) else n.attr
                        )
    return names, files


def lines(spec):
    result = set()
    for interval in spec.split(","):
        if interval == "-":
            continue
        endpoints = interval.split("-")
        start, end = int(endpoints[0]), int(endpoints[-1])
        assert 0 < start <= end
        result.update(range(start, end + 1))
    return result


def examine(wheels, snapshot):
    groups, files = names(wheels)
    entries = {}
    for row in MANIFEST.read_text().splitlines()[1:]:
        path, old, new, spans = row.split("\t")
        assert (
            path not in entries
            and path.startswith("crates/")
            and ".." not in Path(path).parts
        )
        entries[path] = (old, new, lines(spans))
    if snapshot is None:
        past, present = tree(BEFORE), tree(AUDITED)
        assert past.keys() <= present.keys()
        assert set(entries) == {p for p in present if past.get(p) != present[p]}
    total = Counter()
    crates = Counter()
    terms = defaultdict(list)
    markers = []
    for path, (old, new, spans) in entries.items():
        if snapshot is None:
            assert old == past.get(path, "-") and new == present[path]
            history = set()
            if old != "-":
                history.update(
                    line.strip()
                    for line in checked_blob(old, git("cat-file", "blob", old))
                )
            current = checked_blob(new, git("cat-file", "blob", new))
            assert spans == {
                i
                for i, s in enumerate(current, 1)
                if s.strip() and s.strip() not in history
            }, path
        else:
            # Replays a previously verified screen from an exported source
            # snapshot. Only the full-history mode recomputes the line mask.
            current = checked_blob(new, (snapshot / path).read_bytes())
        total["changed_files"] += 1
        total["new_files"] += int(old == "-")
        total["nonblank_unseen_lines"] += len(spans)
        crates[path.split("/")[1]] += 1
        for i, line in enumerate(current, 1):
            if i not in spans:
                continue
            if MARKERS.search(line):
                markers.append([path, i])
            for name in QUOTED.findall(line):
                terms[name].append([path, i])
    intersections = {
        key: sorted(values & terms.keys()) for key, values in groups.items()
    }
    common = set().union(*intersections.values())
    return dict(
        before=BEFORE,
        audited=AUDITED,
        totals=total,
        crates=crates,
        wheel_files=files,
        wheel_names={k: len(v) for k, v in groups.items()},
        markers=markers,
        quoted_identifiers=len(terms),
        overlap=intersections,
        sites={k: terms[k] for k in common},
    )


def main():
    if not __debug__ or sys.version_info[:3] != (3, 14, 5):
        raise RuntimeError("use CPython 3.14.5 with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wheels", type=Path, required=True)
    parser.add_argument(
        "--snapshot", type=Path, help="use an exported pre-audit source tree for replay"
    )
    args = parser.parse_args()
    print(json.dumps(examine(args.wheels, args.snapshot), sort_keys=True, indent=2))


if __name__ == "__main__":
    main()
