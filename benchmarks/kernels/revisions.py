"""Separate compiler/runtime changes from the choice of allocator on Linux."""

import argparse
import json
import platform
import runpy
import subprocess
import sys
import tempfile
from datetime import UTC, datetime
from itertools import permutations
from pathlib import Path
from types import SimpleNamespace

DRIVER = Path(__file__).with_name("run.py")
kernels = SimpleNamespace(**runpy.run_path(str(DRIVER)))
shared = kernels.shared


def reference(group):
    names, size, rounds = group
    command = [sys.executable, "-I", kernels.PY, names[0], str(size), str(rounds)]
    checksum, _ = shared.run(command, b"", timeout=300)["stdout"].splitlines()
    return int(checksum)


def compare(commands, samples, smoke):
    cases = []
    for group in kernels.groups(smoke):
        checksum = reference(group)
        for case in kernels.measure_group(commands, group, samples):
            if case["checksum"] != checksum:
                raise ValueError(f"{group} disagrees with CPython ({checksum})")
            cases.append(case)
    kernels.check_kernels(commands, cases, smoke)
    return cases


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base-compiler", required=True)
    parser.add_argument("--base-runtime", type=Path, required=True)
    parser.add_argument("--compiler", required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--alternate-runtime", type=Path, required=True)
    parser.add_argument("--clang", default="clang-18")
    parser.add_argument("--cpu", type=int)
    parser.add_argument("--samples", type=shared.positive_int, default=6)
    parser.add_argument("--smoke", action="store_true")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if sys.implementation.name != "cpython":
        parser.error("run under the reference CPython interpreter")
    if args.output.exists():
        parser.error("--output must be a new file")
    if args.samples % 6:
        parser.error("--samples must be a multiple of six")

    clang = Path(shared.executable(args.clang))
    builds = {
        "baseline": (args.base_compiler, args.base_runtime),
        "current": (args.compiler, args.runtime),
        "alternate": (args.compiler, args.alternate_runtime),
    }
    orders = list(permutations(builds))
    report = {
        "date_utc": datetime.now(UTC).isoformat(),
        "platform": platform.platform(),
        "cpu": shared.pin_cpu(args.cpu),
        "smoke": args.smoke,
        "python": sys.version,
        "clang": kernels.output(clang, "--version").splitlines()[0],
        "sha256": {
            "python": shared.sha256(Path(sys.executable)),
            "clang": shared.sha256(clang),
            "python_source": shared.sha256(kernels.PY),
            "harness": shared.sha256(Path(__file__)),
            "driver": shared.sha256(DRIVER),
            "timer": shared.sha256(kernels.HERE.parent / "benchmark.py"),
        },
        "builds": {},
        "warmup_order": orders[0],
        "sample_orders": orders * (args.samples // len(orders)),
    }
    with tempfile.TemporaryDirectory() as tmp:
        commands = {}
        for name, (tool, runtime) in builds.items():
            compiler = Path(shared.executable(tool))
            binary = Path(tmp) / name
            subprocess.run(
                [
                    compiler,
                    "build",
                    kernels.PY,
                    "--opt-level",
                    "3",
                    "--no-cache",
                    "--runtime",
                    runtime.resolve(strict=True),
                    "--clang",
                    clang,
                    "-o",
                    binary,
                ],
                check=True,
            )
            commands[name] = [str(binary)]
            report["builds"][name] = {
                "version": kernels.output(compiler, "--version"),
                "compiler_sha256": shared.sha256(compiler),
                "runtime_sha256": shared.sha256(runtime),
                "binary_sha256": shared.sha256(binary),
            }
        report["cases"] = compare(commands, args.samples, args.smoke)
    report["complete"] = True
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open("x") as stream:
        json.dump(report, stream, indent=2)
        stream.write("\n")


if __name__ == "__main__":
    main()
