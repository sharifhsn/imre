"""Measure Linux cold checks, live ty revisions and cached native builds separately."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import select
import statistics
import subprocess
import sys
import tempfile
import time


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def program(root, width, depth, edit):
    """Each leaf runs, and an edit to one default changes the observable result."""
    imports = []
    calls = []
    for i in range(width):
        name = f"leaf_{i}"
        imports.append(f"from {name} import compute_{i}")
        calls.append(f"compute_{i}()")
        if edit and i:
            continue
        functions = [f"def step_0(n: int = {i + edit}) -> int:\n    return n + 1\n"]
        for j in range(1, depth):
            functions.append(f"def step_{j}() -> int:\n    return step_{j-1}() + 1\n")
        functions.append(f"def compute_{i}() -> int:\n    return step_{depth-1}()\n")
        (root / f"{name}.py").write_text("\n".join(functions))
    if not edit:
        (root / "main.py").write_text("\n".join(imports) + "\nprint(" + " + ".join(calls) + ")\n")
    return str(sum(range(width)) + depth * width + edit).encode() + b"\n"


def live(entry, recheck, edit):
    # Keep the same process and Salsa database for all three revisions.
    rows = {}
    start = time.monotonic_ns()
    with subprocess.Popen(
        [recheck, entry], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT
    ) as child:
        try:
            for name in ("cold", "unchanged", "edited"):
                if name != "cold":
                    if name == "edited":
                        edit()
                    start = time.monotonic_ns()
                    child.stdin.write(b"\n")
                    child.stdin.flush()
                ready, _, _ = select.select([child.stdout], [], [], 120)
                elapsed = time.monotonic_ns() - start
                if not ready:
                    raise TimeoutError("no result from the live compiler")
                reply = child.stdout.readline()
                if reply != b"ok\n":
                    raise RuntimeError(reply.decode(errors="replace") or "recheck exited")
                status = Path(f"/proc/{child.pid}/status").read_text().splitlines()
                rss = next(int(row.split()[1]) for row in status if row.startswith("VmHWM:"))
                rows[name] = {"wall_ns": elapsed, "process_high_water_kib": rss}
            child.stdin.close()
            if child.wait(timeout=10):
                raise RuntimeError("recheck failed")
        finally:
            if child.poll() is None:
                child.kill()
    return rows


def build(entry, args, edit, expected):
    results = {}
    binary = entry.with_suffix(".bin")
    cache = entry.parent / "cache"
    env = dict(os.environ, IMRE_CACHE_DIR=str(cache), IMRE_CACHE_TRACE="1")
    command = [
        args.compiler, "build", entry, "--runtime", args.runtime,
        "--opt-level", "3", "-o", binary,
    ]
    for name in ("cold", "unchanged", "edited"):
        if name == "edited":
            expected = edit()
        with tempfile.TemporaryFile() as log:
            start = time.monotonic_ns()
            with subprocess.Popen(command, env=env, stdout=log, stderr=log) as child:
                _, status, usage = os.wait4(child.pid, 0)
                elapsed = time.monotonic_ns() - start
                child.returncode = os.waitstatus_to_exitcode(status)
            log.seek(0)
            report = log.read().decode(errors="replace")
        event = "hit" if name == "unchanged" else "miss"
        if child.returncode or f"imre cache {event}" not in report:
            raise RuntimeError(report)
        result = subprocess.run([binary], check=True, capture_output=True, timeout=30)
        if result.stdout != expected or result.stderr:
            raise RuntimeError((name, expected, result))
        results[name] = {
            "wall_ns": elapsed, "max_rss_kib": usage.ru_maxrss,
            "cache": event, "executable_bytes": binary.stat().st_size,
            "output": expected.decode().strip(),
        }
    return results


def measure(compiler, recheck, runtime):
    return argparse.Namespace(
        compiler=compiler.resolve(), recheck=recheck.resolve(), runtime=runtime.resolve(),
    )


def main():
    if not sys.platform.startswith("linux"):
        raise SystemExit("Linux /proc and wait4 are required")
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("compiler", "runtime", "recheck", "output"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument("--before", type=Path, nargs=3, metavar=("IMRE", "RECHECK", "RUNTIME"))
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--width", type=int, default=24)
    parser.add_argument("--depth", type=int, default=16)
    args = parser.parse_args()
    if args.output.exists() or min(args.width, args.depth, args.rounds) < 1:
        parser.error("supply a new output file and positive dimensions")
    configs = {}
    if args.before:
        if args.rounds % 2:
            parser.error("balanced comparison requires an even number of rounds")
        configs["before"] = measure(*args.before)
    configs["candidate"] = measure(args.compiler, args.recheck, args.runtime)
    data = {
        "rounds": args.rounds, "width": args.width, "depth": args.depth,
        "cpus": sorted(os.sched_getaffinity(0)), "runs": [], "artifacts": {},
    }
    for name, config in configs.items():
        data["artifacts"][name] = {
            key: {"sha256": digest(path), "bytes": path.stat().st_size}
            for key, path in vars(config).items()
        }
    for n in range(args.rounds):
        row = {}
        for name in reversed(configs) if n % 2 else configs:
            with tempfile.TemporaryDirectory() as folder:
                root = Path(folder)
                entry = root / "main.py"

                def edit(root=root):
                    return program(root, args.width, args.depth, 1)

                config = configs[name]
                program(root, args.width, args.depth, 0)
                checks = live(entry, config.recheck, edit)
                expected = program(root, args.width, args.depth, 0)
                row[name] = {"live": checks, "build": build(entry, config, edit, expected)}
        data["runs"].append(row)
    for group in ("live", "build"):
        for phase in ("cold", "unchanged", "edited"):
            samples = {
                name: [run[name][group][phase]["wall_ns"] for run in data["runs"]]
                for name in configs
            }
            times = " ".join(
                f"{name} {statistics.median(values)/1e6:.3f} ms" for name, values in samples.items()
            )
            if args.before:
                ratios = [b/a for a, b in zip(samples["before"], samples["candidate"], strict=True)]
                times += f" paired ratio {statistics.median(ratios):.4f}"
            print(group, phase, times)
    with args.output.open("x") as dest:
        json.dump(data, dest, indent=2)
        dest.write("\n")


if __name__ == "__main__":
    main()
