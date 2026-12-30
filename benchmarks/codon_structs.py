"""Compare immutable value rows with both native compilers on the stock layouts."""

import argparse
import hashlib
import json
import math
import os
import subprocess
import sys
import time
from pathlib import Path
from statistics import median

sys.path.insert(0, str(Path(__file__).resolve().parent))

import benchmark
import struct_edit_density as edits
import struct_points as points

ENGINES = ("imre", "codon")
PASSES = 12
PROBES = 65536


def workloads():
    for n, layout in [
        (10000, "distinct"),
        (1000000, "distinct"),
        (1000000, "shared"),
        (1000000, "replace"),
    ]:
        yield "points", [n, PASSES, layout], (n, points.expected(n, PASSES, layout))
    n = 1000000
    for stride in edits.PATTERNS.values():
        for k in (0, 1, 1000, 10000, 62500, 125000, 250000):
            expected = (n, *edits.checksums(n, k, stride, PASSES, PROBES))
            for name in edits.LAYOUTS:
                yield "edits", [n, k, stride, name, PASSES, PROBES], expected


def source_for_codon(source):
    # Both declarations denote frozen, by-value rows with required fields.
    for old, new in [("from imre import struct\n", ""), ("@struct\n", "@tuple\n")]:
        if source.count(old) != 1:
            raise ValueError(f"unexpected layout fixture, missing unique {old!r}")
        source = source.replace(old, new)
    return source


def prepare(args, work, app, source):
    path = work / f"{app}.py"
    path.write_text(source_for_codon(source.read_text()))
    outputs = {engine: work / f"{engine}-{app}" for engine in ENGINES}
    build = {
        "imre": [
            args.compiler,
            "build",
            source,
            "--runtime",
            args.runtime,
            "--clang",
            args.clang,
            "--no-cache",
            "--opt-level",
            "3",
            "-o",
            outputs["imre"],
        ],
        "codon": [
            args.codon,
            "build",
            "-release",
            "-numerics=py",
            path,
            "-o",
            outputs["codon"],
        ],
    }
    for cmd in build.values():
        subprocess.run(cmd, check=True)
    commands = {k: [binary] for k, binary in outputs.items()}
    commands["python"] = [sys.executable, source]
    return commands, {
        "source": benchmark.sha256(source),
        "adapted": benchmark.sha256(path),
        "binaries": {k: benchmark.sha256(p) for k, p in outputs.items()},
        "build": {k: list(map(str, v)) for k, v in build.items()},
    }


def sample(command, argv, expected, env):
    start = time.perf_counter_ns()
    result = subprocess.run(
        [*command, *map(str, argv)],
        capture_output=True,
        stdin=subprocess.DEVNULL,
        env=env,
        check=True,
        timeout=600,
    )
    wall = time.perf_counter_ns() - start
    if result.stderr:
        raise ValueError(result.stderr[:500])
    rows = result.stdout.splitlines()
    checksums = tuple(float(x) for x in rows[: len(expected)])
    if checksums != expected:
        raise ValueError(f"{command} {argv} gave {checksums}, expected {expected}")
    fields = (
        edits.FIELDS if len(expected) == 3 else ("build_ms", "replace_ms", "scans_ms")
    )
    phases = dict(
        zip(fields, (float(x) * 1000 for x in rows[len(expected) :]), strict=True)
    )
    if any(not math.isfinite(x) or x < 0 for x in phases.values()):
        raise ValueError(f"invalid timings {phases}")
    # The final edit is also part of edits_ms. Count it once.
    internal = sum(x for key, x in phases.items() if key != "last_edit_ms")
    return {
        "wall_ns": wall,
        "execution_ns": round(internal * 1e6),
        "phases": phases,
        "checksums_sha256": hashlib.sha256(
            b"\n".join(rows[: len(expected)])
        ).hexdigest(),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("compiler", "codon", "runtime", "output"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("--clang", default="clang-18")
    parser.add_argument("--samples", type=int, default=8)
    parser.add_argument("--cpu", type=int, required=True)
    args = parser.parse_args()
    if args.samples < 2 or args.samples % 2:
        parser.error("use a positive even number of samples")
    work = args.output.resolve()
    work.mkdir(parents=True, exist_ok=False)
    env = dict(
        os.environ,
        PYTHONPATH=str(benchmark.ROOT / "stdlib"),
        PYTHONHASHSEED="0",
        PYTHONNOUSERSITE="1",
        PYTHONDONTWRITEBYTECODE="1",
        OMP_NUM_THREADS="1",
        CODON_PYTHON="/nonexistent/imre-native-codon-libpython.so",
    )
    result = {
        "tools": {
            k: benchmark.sha256(Path(p))
            for k, p in [
                ("compiler", args.compiler),
                ("runtime", args.runtime),
                ("codon", args.codon),
                ("python", sys.executable),
            ]
        },
        "sources": {},
        "samples": args.samples,
        "cases": [],
        "complete": False,
    }
    commands = {}
    for app, source in [("points", points.SOURCE), ("edits", edits.SOURCE)]:
        commands[app], result["sources"][app] = prepare(args, work, app, source)
    result["cpu"] = benchmark.pin_cpu(args.cpu)
    for app, argv, expected in workloads():
        print(app, *argv, end=" ", flush=True)
        control = sample(commands[app]["python"], argv, expected, env)
        rows = []
        for n in range(-2, args.samples):
            engines = ENGINES if n % 2 == 0 else ENGINES[::-1]
            rows.append(
                {k: sample(commands[app][k], argv, expected, env) for k in engines}
            )
        medians = {
            field: {k: median(row[k][field] for row in rows[2:]) for k in ENGINES}
            for field in ("wall_ns", "execution_ns")
        }
        print(medians, flush=True)
        result["cases"].append(
            {
                "name": app,
                "argv": argv,
                "expected": expected,
                "python": control,
                "warmups": rows[:2],
                "orders": [list(row) for row in rows[2:]],
                "samples": rows[2:],
                "median": medians,
            }
        )
        (work / "results.json").write_text(json.dumps(result, indent=2) + "\n")
    result["complete"] = True
    (work / "results.json").write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
