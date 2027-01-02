"""Interleave a rewrite candidate, a saved baseline and Codon on identical inputs.

Use a completed integer_modes.py output directory with binaries and verified
CPython answers. Comparisons are per policy. Run on a single logical CPU.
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
    APPLICATIONS,
    CASES,
    attribution,
    callgrind,
    describe,
    digest,
    exact,
    machine_code,
    memory,
    payload,
    symbol_counts,
    time_case,
)


def write(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n")


def run(opts, case, policy):
    mode = "default" if policy == "python" else "wrap64"
    base = opts.base / case
    ref = json.loads((base / "summary.json").read_bytes())
    expected = ref["expected"].encode()
    source = opts.apps / case / "python.py"
    saved = base / mode
    baseline_sha = ref["native"][mode]["sha256"]
    if opts.previous is not None:
        prior = opts.previous / case / policy
        manifest = json.loads((prior / "summary.json").read_bytes())
        identity = {
            "source": ref["python_source"],
            "case": case,
            "policy": policy,
            "args": ref["args"],
            "expected": ref["expected"],
            "codon": ref["native"]["codon"]["sha256"],
            "clang": digest(opts.clang),
        }
        if case == "word_count":
            identity["input_sha256"] = ref["input_sha256"]
        for key, value in identity.items():
            if manifest[key] != value:
                raise ValueError(f"incompatible prior run for {case}/{policy}: {key}")
        saved = prior / mode
        baseline_sha = manifest["candidate"]["sha256"]
    codon = base / "codon"
    work = opts.output / case / policy
    work.mkdir(parents=True)
    for path, sha in [
        (source, ref["python_source"]),
        (saved, baseline_sha),
        (codon, ref["native"]["codon"]["sha256"]),
    ]:
        if digest(path) != sha:
            raise ValueError(f"baseline mismatch for {path}")
    operands = ref["args"]
    if case == "word_count":
        if operands != ["words.txt"] or digest(base / "words.txt") != ref["input_sha256"]:
            raise ValueError("word_count input differs from the reference run")
        (work / "words.txt").symlink_to(base / "words.txt")
    binary = work / mode
    llvm = binary.with_suffix(".ll")
    stages = work / (mode + ".stages")
    stages.mkdir()
    subprocess.run(
        [
            opts.compiler,
            "build",
            source,
            "--no-cache",
            "--opt-level",
            "3",
            "--clang",
            opts.clang,
            "-C",
            f"int-overflow={policy}",
            "--emit-llvm",
            llvm,
            "-o",
            binary,
        ],
        cwd=work,
        env=dict(os.environ, IMRE_STAGES=str(stages)),
        check=True,
    )
    answer, usage = memory(work, mode, [binary, *operands], opts.time)
    if answer != expected:
        exact(expected, answer)
    record = {
        "case": case,
        "policy": policy,
        "expected": ref["expected"],
        "cpu": list(os.sched_getaffinity(0)),
        "source": digest(source),
        "args": operands,
        "compiler": digest(opts.compiler),
        "clang": digest(opts.clang),
        "candidate": describe(binary, llvm),
        "process": usage,
        "baseline": digest(saved),
        "codon": digest(codon),
    }
    samples = time_case(
        {"candidate": binary, "baseline": saved, "codon": codon},
        operands,
        work,
        opts.rounds,
        exact,
        (expected, None),
        resource_samples=True,
    )
    record["median"] = samples["median"]
    write(work / "samples.json", samples)
    print(case, mode, samples["median"], flush=True)
    if not opts.skip_instructions:
        trace = binary.with_suffix(".cg")
        proc = subprocess.run(
            [
                opts.valgrind,
                "--tool=callgrind",
                "--dump-instr=yes",
                "--collect-jumps=yes",
                f"--callgrind-out-file={trace}",
                binary,
                *operands,
            ],
            cwd=work,
            check=True,
            stdout=subprocess.PIPE,
        )
        observed = payload(proc.stdout)
        if observed != expected:
            exact(expected, observed)
        stats = attribution(callgrind(trace, None))
        if case == "go":
            stats["physical_methods"] = machine_code(work, mode)
        elif case == "primes":
            stats["physical_methods"] = symbol_counts(work, mode, {"main": "main"})
        record["profile"] = stats
        print(case, mode, stats["instructions"], stats["observed_calls"], flush=True)
    if case == "word_count":
        record["input_sha256"] = digest(work / "words.txt")
        if record["input_sha256"] != ref["input_sha256"]:
            raise ValueError("word_count input changed while measuring")
    write(work / "summary.json", record)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ["compiler", "base", "apps", "clang", "output"]:
        parser.add_argument(
            "--" + option, type=lambda p: Path(p).absolute(), required=True
        )
    parser.add_argument(
        "--case",
        action="append",
        required=True,
        choices=[*CASES, *APPLICATIONS],
    )
    parser.add_argument(
        "--previous",
        type=lambda p: Path(p).absolute(),
        help="Use a verified candidate from a prior compare.py output for the paired baseline",
    )
    parser.add_argument("--mode", action="append", choices=["python", "wrap64"])
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--skip-instructions", action="store_true")
    parser.add_argument("--valgrind", default="valgrind")
    parser.add_argument("--time", default="/usr/bin/time")
    args = parser.parse_args()
    if len(os.sched_getaffinity(0)) != 1 or args.rounds < 6 or args.rounds % 6:
        parser.error("pin one CPU and request a multiple of six rounds")
    args.output.mkdir(parents=True)
    for case in args.case:
        for mode in args.mode or ("python", "wrap64"):
            run(args, case, mode)


if __name__ == "__main__":
    main()
