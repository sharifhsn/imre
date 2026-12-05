"""Compare the packaged .NET app on Imre's original telemetry workload."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import tempfile

import runtime_suite as suite
import telemetry_benchmark as telemetry


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("assembly", type=Path)
    reference = parser.add_mutually_exclusive_group(required=True)
    reference.add_argument("--native", type=Path)
    reference.add_argument("--baseline", type=Path, help="alternate two managed packages")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--cpu", type=int)
    args = parser.parse_args()

    assembly = args.assembly.resolve(strict=True)
    dotnet = os.environ.get("DOTNET", "dotnet")
    artifacts = {"app": assembly, "runtime": assembly.with_name("Imre.Managed.dll")}
    if args.baseline:
        baseline = args.baseline.resolve(strict=True)
        artifacts["baseline_app"] = baseline
        artifacts["baseline_runtime"] = baseline.with_name("Imre.Managed.dll")
        commands = {"before": [dotnet, str(baseline)], "after": [dotnet, str(assembly)]}
    else:
        native = args.native.resolve(strict=True)
        artifacts["native"] = native
        commands = {
            "cpython": [sys.executable, "-B", "-s", "-m", "telemetry_comparison"],
            "imre": [str(native)],
            "dotnet": [dotnet, str(assembly)],
        }
    suite.ENGINES = tuple(commands)
    env = {**os.environ, "PYTHONPATH": str(suite.ROOT / "examples")}
    cpu = args.cpu if args.cpu is not None else min(os.sched_getaffinity(0))
    os.sched_setaffinity(0, {cpu})
    validator = telemetry.validator
    (trace,) = telemetry.workloads([4096], 1_000_000, ["report-mixed"])
    sample_dir = suite.ROOT / "examples/telemetry_comparison/sample"

    def read_sample(name):
        rows = (sample_dir / f"{name}.txt").read_text().splitlines()[1:]
        return [tuple(map(int, row.split())) for row in rows]

    sample = validator.case(
        "sample", read_sample("reference"), read_sample("observed"), "report", 3, 1
    )
    cases = [
        ("Sample report", sample),
        ("Upstream mixed report", validator.case_from_record(trace["case"])),
    ]
    rows = []
    with tempfile.TemporaryDirectory(dir=args.output.resolve().parent) as tmp:
        for label, value in cases:
            directory = Path(tmp) / value.label
            directory.mkdir()
            validator.materialize(value, directory)
            expected = validator.oracle(value)
            case = suite.Case(
                label, f"{value.arguments[-1]} repetitions", "telemetry_comparison",
                directory, value.arguments, expected["stdout"].encode(),
                expected["files"]["report.txt"],
            )
            rows.append(suite.measure(case, commands, env))
    hashes = {
        name: hashlib.sha256(file.read_bytes()).hexdigest()
        for name, file in artifacts.items()
    }
    args.output.write_text(json.dumps({
        "host": platform.platform(),
        "cpu": cpu,
        "cpython": sys.version,
        "dotnet_runtimes": subprocess.check_output([dotnet, "--list-runtimes"], text=True),
        "hashes": hashes,
        "workloads": rows,
    }, indent=2) + "\n")
    for result in rows:
        print(result["name"])
        for engine in suite.ENGINES:
            times = [row[engine] / 1e6 for row in result["samples_ns"]]
            print(f"  {engine}: {statistics.median(times):.2f} ms median "
                  f"({min(times):.2f}–{max(times):.2f} ms)")


if __name__ == "__main__":
    main()
