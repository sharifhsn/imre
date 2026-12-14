"""Compare native list specializations with two hand-written functions (Python 3.12+)."""

import argparse
import hashlib
import json
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
from time import perf_counter_ns


GENERIC = """def first[T](xs: list[T]) -> T:
    return xs[0]
"""
MANUAL = """def first_int(xs: list[int]) -> int:
    return xs[0]


def first_pair(xs: list[tuple[int, int]]) -> tuple[int, int]:
    return xs[0]
"""
WORK = """
n = int(input())
items = [1]
pairs = [(3, 7)]
total = 0
for i in range(n):
    items[0] = (i + total) & 65535
    total = (total + first_int(items) + first_pair(pairs)[i & 1]) & 65535
    total = (total ^ first_int(items)) & 65535
print(total)
"""


def timed(command, stdin=b""):
    start = perf_counter_ns()
    result = subprocess.run(command, input=stdin, stdout=subprocess.PIPE, timeout=120, check=True)
    return (perf_counter_ns() - start) / 1e6, result.stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--iterations", type=int, default=500_000)
    parser.add_argument("--rounds", type=int, default=10)
    args = parser.parse_args()
    if args.iterations < 1 or args.rounds < 2:
        parser.error("use positive iterations and at least two rounds")

    sources = {
        "generic": GENERIC + WORK.replace("first_int", "first").replace("first_pair", "first"),
        "manual": MANUAL + WORK,
    }
    stdin = f"{args.iterations}\n".encode()
    results = {}
    with tempfile.TemporaryDirectory(prefix="imre-generics-") as tmp:
        root = Path(tmp)
        for name, source in sources.items():
            (root / f"{name}.py").write_text(source)
            results[name] = {"build_ms": [], "run_ms": []}
        _, expected = timed([sys.executable, root / "generic.py"], stdin)
        # Each pair uses both paths. Alternate the order and discard the warmup pair.
        for i in range(args.rounds + 1):
            order = list(sources) if i % 2 else list(reversed(sources))
            for name in order:
                binary = root / name
                binary.unlink(missing_ok=True)
                elapsed, _ = timed([
                    args.compiler.resolve(), "build", root / f"{name}.py",
                    "--runtime", args.runtime.resolve(), "--opt-level", "3",
                    "--no-cache", "--quiet", "-o", binary,
                ])
                if i:
                    results[name]["build_ms"].append(elapsed)
            for name in order:
                elapsed, actual = timed([root / name], stdin)
                if actual != expected:
                    raise RuntimeError(f"{name} returned {actual!r}, expected {expected!r}")
                if i:
                    results[name]["run_ms"].append(elapsed)
        for name, row in results.items():
            row["bytes"] = (root / name).stat().st_size
            row["source_sha256"] = hashlib.sha256(sources[name].encode()).hexdigest()
            for metric in ("build_ms", "run_ms"):
                row[f"median_{metric}"] = statistics.median(row[metric])
        print(json.dumps({"iterations": args.iterations, "checksum": expected.decode().strip(),
                          "python": sys.version, "results": results}, indent=2))


if __name__ == "__main__":
    main()
