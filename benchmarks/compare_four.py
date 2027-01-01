"""Compare four native builds against one fresh Python reference."""

import argparse
import json
import sys
from pathlib import Path
from statistics import median
from tempfile import TemporaryDirectory

from codon_applications import run
from codon_native import resources
from native_profile import digest


def order(index):
    return [(max(index, 0) + offset) % 4 for offset in (0, 1, 3, 2)]


def paired(data, candidate, baseline, timer=0):
    """Check the recorded experiment design and compare within each round."""
    samples = data["samples"]
    if not samples or len(samples) % 16:
        raise ValueError("incomplete four-round cycle")
    ratios = []
    for index in range(len(samples) // 4):
        block = samples[index * 4 : index * 4 + 4]
        if [(row["round"], row["engine"]) for row in block] != [
            (index, engine) for engine in order(index)
        ]:
            raise ValueError(f"unexpected order in round {index}")
        times = {row["engine"]: row["ns"][timer] for row in block}
        ratios.append(times[candidate] / times[baseline])
    return dict(wins=sum(x < 1 for x in ratios), rounds=len(ratios), ratio=median(ratios))


def compare(source, executables, cycles):
    if cycles < 1 or len(executables) != 4:
        raise ValueError("expected four executables and at least one cycle")
    source = source.resolve(strict=True)
    fingerprint = digest(source)
    paths = [path.resolve(strict=True) for path in executables]
    rows = []
    hashes = [digest(path) for path in paths]
    with TemporaryDirectory() as work:
        cwd = Path(work)
        expected, reference = run([sys.executable, "-IB", source], cwd)
        if not any(expected):
            raise ValueError("the workload must have an observable result")
        for index in range(-1, 4 * cycles):
            # A Williams design balances positions and immediate predecessor
            # within each block of four rounds. Exclude round -1 as warmup.
            for engine in order(index):
                before = resources.snapshot()
                result, duration = run([paths[engine]], cwd)
                counters = resources.delta(before, resources.snapshot())
                if result != expected:
                    raise ValueError(f"reference mismatch on engine {engine}, round {index}")
                if index >= 0:
                    rows.append(dict(round=index, engine=engine, ns=duration, counters=counters))
            print(f"finished round {index}", file=sys.stderr, flush=True)
    if fingerprint != digest(source):
        raise ValueError("reference changed during measurements")
    if hashes != [digest(path) for path in paths]:
        raise ValueError("executable changed during measurements")
    return dict(
        python_source=fingerprint,
        expected=expected[0].decode(),
        image=expected[1],
        reference_ns=reference,
        binaries=hashes,
        medians_ns=[
            [median(row["ns"][j] for row in rows if row["engine"] == i) for j in range(2)]
            for i in range(4)
        ],
        samples=rows,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("executables", type=Path, nargs=4)
    parser.add_argument("--cycles", type=int, default=3)
    args = parser.parse_args()
    print(json.dumps(compare(args.source, args.executables, args.cycles), indent=2))
