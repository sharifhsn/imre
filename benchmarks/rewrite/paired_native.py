"""Compare two compiler revisions on one self-timing, CPython-equivalent program.

Keep all inputs fixed across both compilers. Use workloads whose outputs also
agree in wrapping mode if including that policy. A probe is a measurement of
this source and its environment, never a score on an application suite.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from integer_modes import (
    attribution,
    callgrind,
    describe,
    digest,
    exact,
    memory,
    payload,
    time_case,
)


def compare(opts, mode):
    work = opts.output / mode
    work.mkdir(parents=True)
    source = opts.source.resolve()
    operands = opts.operands
    expected, cpython = memory(
        work, "cpython", [sys.executable, "-IB", source, *operands], opts.timer
    )
    record = {
        "source": digest(source),
        "policy": mode,
        "arguments": operands,
        "expected": expected.decode(),
        "cpu": list(os.sched_getaffinity(0)),
        "cpython": {**cpython, "sha256": digest(Path(sys.executable))},
        "clang": digest(opts.clang),
    }
    builds = {}
    for label, compiler in [("before", opts.before), ("after", opts.after)]:
        binary = work / label
        builds[label] = binary
        ir = binary.with_suffix(".ll")
        subprocess.run(
            [
                compiler,
                "build",
                source,
                "--no-cache",
                "--opt-level",
                "3",
                "-C",
                "int-overflow=" + mode,
                "--clang",
                opts.clang,
                "-o",
                binary,
                "--emit-llvm",
                ir,
                "--emit-c",
                binary.with_suffix(".c"),
            ],
            check=True,
        )
        got, process = memory(work, label, [binary, *operands], opts.timer)
        if got != expected:
            exact(expected, got)
        profile = work / (label + ".cg")
        observed = subprocess.run(
            [
                opts.valgrind,
                "--tool=callgrind",
                "--dump-instr=yes",
                "--collect-jumps=yes",
                f"--callgrind-out-file={profile}",
                binary,
                *operands,
            ],
            cwd=work,
            stdout=subprocess.PIPE,
            check=True,
        )
        got = payload(observed.stdout)
        if got != expected:
            exact(expected, got)
        record[label] = {
            **describe(binary, ir),
            "compiler": digest(compiler),
            "process": process,
            **attribution(callgrind(profile)),
        }
    samples = time_case(
        builds,
        operands,
        work,
        opts.rounds,
        exact,
        (expected, None),
        resource_samples=True,
    )
    if digest(source) != record["source"] or any(
        digest(binary) != record[label]["sha256"] for label, binary in builds.items()
    ):
        raise ValueError("benchmark source or executable changed during measurement")
    record["samples"] = samples
    print(source.name, operands, mode, samples["median"], flush=True)
    (work / "summary.json").write_text(json.dumps(record, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ["before", "after", "source", "clang", "output"]:
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--timer", default="/usr/bin/time")
    parser.add_argument("--valgrind", default="valgrind")
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--mode", choices=["python", "wrap64"], action="append")
    parser.add_argument("operands", nargs=argparse.REMAINDER)
    opts = parser.parse_args()
    if opts.operands[:1] == ["--"]:
        opts.operands = opts.operands[1:]
    if len(os.sched_getaffinity(0)) != 1 or opts.rounds < 2 or opts.rounds % 2:
        parser.error("pin one CPU and use a positive even number of rounds")
    opts.output = opts.output.resolve()
    opts.source = opts.source.resolve(strict=True)
    for mode in opts.mode or ("python", "wrap64"):
        compare(opts, mode)


if __name__ == "__main__":
    main()
