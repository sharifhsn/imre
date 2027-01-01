"""Collect or decode one Callgrind instruction trace from a native program."""

import argparse
import csv
import json
import os
import re
import shutil
import subprocess
from collections import Counter
from pathlib import Path

from dependency_profile import callgrind
from native_profile import annotate, digest


def assembly(binary, addresses, names):
    """Join object-relative addresses only within the recorded executable."""
    # One symbol at a time avoids retaining a compiler-sized disassembly.
    rows = []
    aliases = {obj for obj, _, _ in addresses if obj}
    matching = {obj for obj in aliases if Path(obj).resolve() == binary}
    for name in names:
        costs = Counter()
        for (obj, function, pc), count in addresses.items():
            if function == name and obj in matching:
                costs[pc] += count
        if not costs:
            raise ValueError(f"No recorded instructions in {binary.name} for {name!r}")
        listing = subprocess.check_output(
            ["objdump", "-d", "--no-show-raw-insn", f"--disassemble={name}", binary],
            text=True,
        )
        for line in listing.splitlines():
            match = re.fullmatch(r"\s*([0-9a-fA-F]+):\s+(.+)", line)
            if match:
                address = int(match[1], 16)
                rows.append((name, hex(address), costs.pop(address, 0), match[2]))
        if costs:
            raise ValueError(
                f"{len(costs)} unmatched instruction addresses for {name!r}"
            )
    return rows


def summary(path, out, binary, symbols, functions):
    addresses = Counter() if functions else None
    data = callgrind(path, addresses)
    if symbols:
        annotate(data["functions"], symbols.read_text())
    if functions:
        rows = assembly(binary, addresses, functions)
        with (out / "assembly.tsv").open("x", newline="") as target:
            writer = csv.writer(target, delimiter="\t")
            writer.writerow(["symbol", "address", "count", "instruction"])
            writer.writerows(rows)
    (out / "profile.json").write_text(json.dumps(data, indent=2) + "\n")
    print(f"{data['total_instructions']:,} executed instructions")
    for row in data["functions"][:12]:
        print(f"{row['self_fraction']:7.2%} {row['calls']:>12,}  {row['name']}")


def collect(args):
    out = args.output
    out.mkdir(exist_ok=False, parents=True)
    program = args.command
    if program[:1] == ["--"]:
        program = program[1:]
    metadata = {}
    if args.trace:
        if program or args.expected or args.stdin:
            raise ValueError("Trace replay cannot run a command or verify I/O")
        trace = args.trace.resolve(strict=True)
        if args.function and not (args.binary and args.sha256):
            raise ValueError("Assembly replay needs --binary and its recorded --sha256")
        binary = args.binary.resolve(strict=True) if args.binary else None
        if binary and digest(binary) != args.sha256:
            raise ValueError("Recorded binary hash mismatch")
        metadata["replayed"] = True
    else:
        if not program or args.binary or args.sha256:
            raise ValueError("Provide a command after -- or a captured --trace")
        found = shutil.which(program[0])
        if not found:
            raise FileNotFoundError(program[0])
        binary = Path(found).resolve(strict=True)
        before = digest(binary)
        trace = (out / "callgrind.out").absolute()
        command = [
            "valgrind",
            "--tool=callgrind",
            "--dump-instr=yes",
            "--collect-jumps=yes",
            f"--callgrind-out-file={trace}",
            *program,
        ]
        metadata.update(
            command=program,
            cwd=str(Path.cwd()),
            affinity=sorted(os.sched_getaffinity(0)),
            valgrind=subprocess.check_output(
                ["valgrind", "--version"], text=True
            ).strip(),
            stdin_sha256=digest(args.stdin) if args.stdin else None,
        )
        with (
            (args.stdin or Path(os.devnull)).open("rb") as source,
            (out / "stdout").open("xb") as stdout,
            (out / "stderr").open("xb") as stderr,
        ):
            subprocess.run(
                command, stdin=source, stdout=stdout, stderr=stderr, check=True
            )
        if before != digest(binary):
            raise ValueError("The executable changed during collection")
        actual = digest(out / "stdout")
        metadata.update(stdout_sha256=actual, output_checked=bool(args.expected))
        if args.expected and actual != digest(args.expected):
            raise ValueError("Program stdout differs from the expected file")
    metadata.update(
        binary=str(binary) if binary else None,
        binary_sha256=digest(binary) if binary else None,
        trace_sha256=digest(trace),
        symbols_sha256=digest(args.symbols) if args.symbols else None,
    )
    (out / "manifest.json").write_text(json.dumps(metadata, indent=2) + "\n")
    summary(trace, out, binary, args.symbols, args.function)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument(
        "--trace", type=Path, help="Decode a previously collected trace"
    )
    parser.add_argument(
        "--binary", type=Path, help="Original executable for trace replay"
    )
    parser.add_argument("--sha256", help="Original binary hash for trace replay")
    parser.add_argument("--stdin", type=Path)
    parser.add_argument("--expected", type=Path, help="Require byte-identical stdout")
    parser.add_argument("--symbols", type=Path, help="This build's functions.tsv")
    parser.add_argument(
        "--function", action="append", default=[], help="Raw symbol to disassemble"
    )
    parser.add_argument("command", nargs=argparse.REMAINDER)
    collect(parser.parse_args())


if __name__ == "__main__":
    main()
