"""Retest two saved integer policy builds under alternating execution order."""

import argparse
import hashlib
import json
from pathlib import Path
import statistics
from tempfile import TemporaryDirectory

from codon_applications import run, time_case
from integer_modes import exact
from native_profile import digest


def compare(directories, mode, rounds, reference=None, codon=False):
    """Reject binaries or references from another saved revision of the workload."""
    keys = ("python_source", "args", "expected")
    metadata = None
    binaries, identities = {}, {}
    for name, directory in directories.items():
        record = json.loads((directory / "summary.json").read_text())
        current = {key: record[key] for key in keys}
        if metadata is not None and metadata != current:
            raise ValueError("different workloads, arguments or reference results")
        metadata = current
        binary = (directory / mode).resolve()
        if digest(binary) != record["native"][mode]["sha256"]:
            raise ValueError(f"{name} executable differs from its saved profile")
        binaries[name] = binary
        identities[name] = record["native"][mode]["sha256"]
    if codon:
        directory = directories["after"]
        binary = (directory / "codon").resolve()
        record = json.loads((directory / "summary.json").read_text())
        if digest(binary) != record["native"]["codon"]["sha256"]:
            raise ValueError("Codon executable differs from its saved profile")
        binaries["codon"] = binary
        identities["codon"] = record["native"]["codon"]["sha256"]
    with TemporaryDirectory() as work:
        if reference:
            data = json.loads(reference.read_text())["cases"][directories["after"].name]
            if data["python_source"]["sha256"] != metadata["python_source"]:
                raise ValueError("different reference workload")
            args = data["arguments"]
            (output, image), _ = run([binaries["before"], *args], Path(work))
            if image or hashlib.sha256(output).hexdigest() != data["stdout_sha256"]:
                raise ValueError("output differs from the saved CPython result")
            metadata.update(args=args, expected=output.decode())
        samples = time_case(
            binaries, metadata["args"], Path(work), rounds, exact,
            (metadata["expected"].encode(), None), resource_samples=True,
        )
    result = dict(metadata, mode=mode, executables=identities)
    times = samples["samples_wall_execution_ns"]
    for index, metric in enumerate(("wall", "execution")):
        ratios = [
            new[index] / old[index]
            for old, new in zip(times["before"], times["after"], strict=True)
        ]
        result[metric] = {
            "after_wins": sum(value < 1 for value in ratios),
            "paired_ratio": statistics.median(ratios),
        }
    result["samples"] = samples
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("before", "after"):
        parser.add_argument(name, type=Path, help="saved case directory with binaries and summary")
    parser.add_argument("--mode", choices=("wrap64", "default"), required=True)
    parser.add_argument("--rounds", type=int, default=36)
    parser.add_argument("--reference", type=Path, help="full application report with CPython output hashes")
    parser.add_argument("--codon", action="store_true", help="include current Codon binary")
    args = parser.parse_args()
    period = 6 if args.codon else 2
    if args.rounds < period or args.rounds % period:
        parser.error(f"use a multiple of {period} rounds to balance orders")
    directories = {"before": args.before, "after": args.after}
    print(json.dumps(compare(directories, args.mode, args.rounds, args.reference, args.codon), indent=2))


if __name__ == "__main__":
    main()
