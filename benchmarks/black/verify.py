"""Audit a completed Black comparison against the recorded CPython output."""

import argparse
import hashlib
import itertools
import json
import re
from pathlib import Path
from statistics import median

import compare

HERE = Path(__file__).resolve().parent
REFERENCE = HERE / "python.json"
REFERENCE_SHA = "7270f5f5c62029e2132c9aebf0792c5b9b4610bd4794880b7a87175c097d0098"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check_hash(value):
    require(
        isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value),
        "invalid SHA-256",
    )


def verify(data, *, native=False, timed=False):
    require(digest(REFERENCE) == REFERENCE_SHA, "reference has changed")
    ref = json.loads(REFERENCE.read_bytes())
    pin = HERE / "inputs.json"
    manifest = json.loads(pin.read_bytes())
    require(data["complete"] is True, "partial run")
    require(data["python"].startswith("3.14.5 "), "unexpected reference interpreter")
    require(
        data["input_sha256"] == ref["input_sha256"] == digest(pin), "corpus mismatch"
    )
    require(data["harness_sha256"] == digest(HERE / "compare.py"), "harness mismatch")
    require(data["wheels"] == compare.PINS == ref["wheels"], "package mismatch")
    require(data["entry"] == ref["entry"], "Black entry point changed")
    require(data["site"] == ref["site"], "wheel tree or file modes differ")
    programs = data["programs"]
    require(set(data["cases"]) == set(manifest), "project inventory differs")
    samples = data["samples"]
    require(
        type(samples) is int and samples >= 0 and samples % 6 == 0, "incomplete cycles"
    )
    if data["reference_only"] is True:
        require(
            not native and not timed, "CPython reference cannot verify native execution"
        )
        require(
            list(programs) == ["cpython"] and samples == 0,
            "unexpected reference fields",
        )
    else:
        require(data["reference_only"] is False, "missing run type")
        require(
            list(programs) in (["cpython", "imre"], ["cpython", "imre", "ruff"]),
            "missing programs",
        )
        require(data["build"]["exit"] == 0, "native compilation failed")
        for tool in ("compiler", "runtime", "clang"):
            check_hash(data["build"][tool])
        require(len(set(programs.values())) == len(programs), "identical executables")
    for value in programs.values():
        check_hash(value)
    if timed:
        require(samples > 0, "no timed comparisons")
    if samples:
        require(
            "ruff" in programs and len(data["affinity"]) == 1,
            "timing needs Ruff and one CPU",
        )
    if "ruff" in programs:
        require(data["ruff_version"].startswith("ruff "), "missing Ruff version")
    orders = list(itertools.permutations(programs))
    rows = []
    for name, spec in manifest.items():
        inputs = spec["files"]
        expected = ref["cases"][name]["outputs"]["cpython"]
        case = data["cases"][name]
        outputs = case["outputs"]
        require(
            set(outputs) == set(case["changed"]) == set(programs),
            f"{name} missing checks",
        )
        for engine, files in outputs.items():
            require(set(files) == set(inputs), f"{name} missing input or extra output")
            for file in files.values():
                check_hash(file["sha256"])
                require(
                    type(file["bytes"]) is int
                    and file["bytes"] >= 0
                    and file["mode"] == 0o644,
                    f"{name} metadata",
                )
            require(
                case["changed"][engine] == compare.changed(inputs, files),
                f"{name} changed files",
            )
            if engine == "ruff":
                require(
                    case["ruff_differs_from_black"] == compare.changed(files, expected),
                    f"{name} Ruff differences",
                )
            else:
                require(
                    files == expected, f"{name} {engine} differs from CPython Black"
                )
        measurements = case["measurements"]
        require(len(measurements) == samples, f"{name} missing timing")
        for i, times in enumerate(measurements):
            require(tuple(times) == orders[i % len(orders)], f"{name} unbalanced order")
            require(
                all(type(ns) is int and ns > 0 for ns in times.values()),
                f"{name} invalid time",
            )
        durations = {}
        if samples:
            durations = {p: median(t[p] for t in measurements) for p in programs}
            require(case["wall_median_ns"] == durations, f"{name} incorrect medians")
        rows.append((name, len(inputs), len(case["changed"]["cpython"]), durations))
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", nargs="?", type=Path, default=REFERENCE)
    parser.add_argument("--native", action="store_true")
    parser.add_argument("--timed", action="store_true")
    args = parser.parse_args()
    data = json.loads(args.report.read_bytes())
    for name, files, changed, durations in verify(
        data, native=args.native, timed=args.timed
    ):
        print(name, files, "files", changed, "changed")
        if durations:
            for engine, ns in durations.items():
                print(f"  {engine} {ns / 1e6:.3f} ms")
            print(
                f"  Imre / Ruff wall time {durations['imre'] / durations['ruff']:.3f}x"
            )
    print(
        "CPython reference only"
        if data["reference_only"]
        else "Native Black output checked"
    )


if __name__ == "__main__":
    main()
