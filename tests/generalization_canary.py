"""Verify the paired compiler also passes the unchanged performance canary."""

import argparse
import csv
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def compare(root, audit, original_tools=False):
    if not __debug__ or sys.version_info[:3] != (3, 14, 5):
        raise ValueError("use CPython 3.14.5 with assertions enabled")
    benchmark = Path(__file__).resolve().parents[1] / "benchmarks/diagnostic_report"
    pinned = benchmark / "evidence"
    results = root / "results"
    head = json.loads(audit.read_text().splitlines()[0])

    def read(name):
        return json.loads((results / name).read_text())

    common = ("manifest.json", "reference.json", "asan.json", "lifecycle.csv")
    for name in common:
        if digest(results / name) != digest(pinned / name):
            raise ValueError(f"{name} differs from pinned canary")
    detail = subprocess.check_output(
        [sys.executable, "-IB", benchmark / "audit.py", root]
    )
    if detail != (pinned / "audit.json").read_bytes():
        raise ValueError("independent row audit differs from pinned canary")
    build = read("build.json")
    baseline = json.loads((pinned / "build.json").read_text())
    assert build["tools"]["new"] == [head["compiler"], head["runtime"]]
    matching_artifacts = (
        build["tools"]["old"] == baseline["tools"]["old"]
        and build["python_sha256"] == baseline["python_sha256"]
    )
    if original_tools and not matching_artifacts:
        raise ValueError("original interpreter and pre-collector tools required")
    gate = read("verified.json")
    assert gate["build"] == digest(results / "build.json")
    assert gate["reference"] == digest(results / "reference.json")
    assert gate["arms"] == json.loads((pinned / "verified.json").read_text())["arms"]
    for binary, expected in build["binaries"].items():
        assert digest(root / "bin" / binary) == expected
    with (results / "lifecycle.csv").open() as f:
        lifecycle = [{k: int(v) for k, v in row.items()} for row in csv.DictReader(f)]
    return dict(
        matched={name: digest(pinned / name) for name in (*common, "audit.json")},
        same_interpreter_and_prior_tools=matching_artifacts,
        tools=build["tools"],
        binaries=build["binaries"],
        gate=gate,
        reference=read("reference.json"),
        sanitizer=read("asan.json"),
        lifecycle=lifecycle,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("audit", type=Path)
    parser.add_argument("--original-tools", action="store_true")
    args = parser.parse_args()
    result = compare(args.root, args.audit, args.original_tools)
    print(json.dumps(result, sort_keys=True, indent=2))
