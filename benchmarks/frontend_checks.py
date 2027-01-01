"""Compare fresh process checks and enforce identical observable diagnostics on Linux."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


def check(compiler, flags):
    with tempfile.TemporaryFile() as stdout, tempfile.TemporaryFile() as stderr:
        start = time.monotonic_ns()
        with subprocess.Popen([compiler, "check", *flags], stdout=stdout, stderr=stderr) as child:
            _, status, usage = os.wait4(child.pid, 0)
            elapsed = time.monotonic_ns() - start
            child.returncode = os.waitstatus_to_exitcode(status)
        stdout.seek(0)
        stderr.seek(0)
        return (
            (child.returncode, stdout.read(), stderr.read()),
            {
                "wall_ns": elapsed,
                "cpu_ms": round((usage.ru_utime + usage.ru_stime) * 1000, 3),
                "max_rss_kib": usage.ru_maxrss,
            },
        )


def compare():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--diagnostic", help="require exit status 1 and this text in stderr")
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("entry", type=Path)
    parser.add_argument("flags", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.output.exists() or args.rounds <= 0 or args.rounds % 2:
        parser.error("supply a new output path and an even positive number of rounds")
    compilers = {"before": args.before.resolve(), "after": args.after.resolve()}
    data = {
        "cpus": sorted(os.sched_getaffinity(0)),
        "entry_sha256": hashlib.sha256(args.entry.read_bytes()).hexdigest(),
        "checks": [],
    }
    expected = None
    for i in range(args.rounds):
        result = {}
        for name in reversed(compilers) if i % 2 else compilers:
            outcome, result[name] = check(compilers[name], [args.entry, *args.flags])
            if expected is None:
                status, _, stderr = outcome
                if args.diagnostic:
                    if status != 1 or args.diagnostic.encode() not in stderr:
                        raise RuntimeError(outcome)
                elif status:
                    raise RuntimeError(outcome)
                expected = outcome
                data["exit_code"] = status
            elif expected != outcome:
                raise RuntimeError((expected, outcome))
        data["checks"].append(result)
    for name, path in compilers.items():
        with path.open("rb") as stream:
            data[f"{name}_sha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
        print(name, {
            key: statistics.median(pair[name][key] for pair in data["checks"])
            for key in data["checks"][0][name]
        })
    with args.output.open("x") as stream:
        json.dump(data, stream, indent=2)
        stream.write("\n")


if __name__ == "__main__":
    compare()
