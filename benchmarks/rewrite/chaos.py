"""Check actual Chaos images before timing any candidate.

Use the original Codon checkout, including both Python and Codon sources.
The optional small workload scales each image dimension by eight and work
by 64. It is for attribution. Only the untouched inputs count for the suite.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import statistics
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from dependency_profile import callgrind
from integer_modes import describe, digest

FULL_ORACLE = "02824530e4f075c38375c5681d6590977bd6ffb2ac93a651a15ea2d2bc286cbf"


def inputs(folder, source, small):
    if not small:
        return source
    text = source.read_text()
    for name, old, new in [
        ("WIDTH", 2048, 256),
        ("HEIGHT", 2048, 256),
        ("ITERATIONS", 1000000, 15625),
    ]:
        text, n = re.subn(
            rf"^DEFAULT_{name} = {old}\b",
            f"DEFAULT_{name} = {new}",
            text,
            flags=re.MULTILINE,
        )
        if n != 1:
            raise ValueError(f"Unexpected source constant {name}")
    result = folder / source.name
    result.write_text(text)
    return result


def image(actual, expected):
    """Decoding explains mismatches. Only raw equality qualifies."""
    info = {
        "bytes": len(actual),
        "sha256": hashlib.sha256(actual).hexdigest(),
        "exact": actual == expected,
    }
    if actual != expected:
        if len(actual) != len(expected):
            try:
                actual = actual.decode("utf-8").encode("latin1")
            except UnicodeError:
                return info
            info["latin1_sha256"] = hashlib.sha256(actual).hexdigest()
        header = expected.index(b"\n255\n") + 5
        if len(actual) == len(expected) and actual[:header] == expected[:header]:
            info["different_pixels"] = sum(
                actual[i : i + 3] != expected[i : i + 3]
                for i in range(header, len(expected), 3)
            )
    return info


def measured(folder, timer, command):
    record = folder / "time"
    proc = subprocess.run(
        [timer, "-f", "%e %U %S %M", "-o", record, *command],
        cwd=folder,
        check=True,
        stdout=subprocess.PIPE,
        timeout=600,
    )
    wall, user, system, peak = record.read_text().split()
    return proc.stdout, {
        "wall_s": float(wall),
        "user_s": float(user),
        "sys_s": float(system),
        "peak_kib": int(peak),
    }


def perform(folder, timer, command):
    dest = folder / "image.ppm"
    dest.unlink(missing_ok=True)
    stdout, metrics = measured(folder, timer, [*command, dest])
    kernel = float(stdout.strip())
    if not math.isfinite(kernel) or kernel <= 0:
        raise ValueError("Missing positive self-timing")
    metrics["inner_s"] = kernel
    return dest.read_bytes(), metrics


def profile(folder, command, expected):
    trace, picture = folder / "run.cg", folder / "instrumented.ppm"
    picture.unlink(missing_ok=True)
    subprocess.run(
        [
            "valgrind",
            "--tool=callgrind",
            "--quiet",
            f"--callgrind-out-file={trace}",
            *command,
            picture,
        ],
        cwd=folder,
        check=True,
        timeout=1200,
        stdout=subprocess.PIPE,
    )
    if picture.read_bytes() != expected:
        raise ValueError("Image changed under instrumentation")
    data = callgrind(trace)
    keys = ("name", "calls", "self_instructions")
    return {
        "instructions": data["total_instructions"],
        "costs": [
            {key: f[key] for key in keys}
            for i, f in enumerate(data["functions"])
            if i < 12
            or f["name"] in ("GC_malloc", "GC_malloc_atomic", "GC_malloc_kind")
        ],
    }


def run(opts, folder):
    sources = opts.root.resolve() / "bench" / "codon"
    py, cod = [
        inputs(folder, sources / f"chaos.{ext}", opts.small) for ext in ("py", "codon")
    ]
    timer = opts.timer.resolve()
    truth, ref = perform(folder, timer, [sys.executable, "-IBS", py])
    side = 256 if opts.small else 2048
    magic = f"P6\n{side} {side}\n255\n".encode()
    if not truth.startswith(magic) or len(truth) != len(magic) + 3 * side * side:
        raise ValueError("Invalid CPython oracle")
    if not opts.small and hashlib.sha256(truth).hexdigest() != FULL_ORACLE:
        raise ValueError("Full CPython output differs from the published oracle")
    data = {
        "side": side,
        "iterations": 15625 if opts.small else 1000000,
        "cpu": list(os.sched_getaffinity(0)),
        "cpython": sys.version.split()[0],
        "sources": {p.name: digest(p) for p in (py, cod)},
        "reference": {"image": image(truth, truth), "run": ref},
        "clang_sha256": digest(opts.clang),
        "builds": {},
        "rounds": [],
    }
    commands = {}
    for name, compiler in [
        ("codon", opts.codon),
        ("before", opts.before),
        ("imre", opts.compiler),
    ]:
        if not compiler:
            continue
        for mode in ("native",) if name == "codon" else ("python", "wrap64"):
            key = name if name == "codon" else f"{name}-{mode}"
            binary = folder / key
            build = [compiler.resolve(), "build"]
            if name == "codon":
                build += ["-release", "-o", binary, cod]
            else:
                build += [
                    py,
                    "--opt-level",
                    "3",
                    "--quiet",
                    "--no-cache",
                    "--clang",
                    opts.clang.resolve(),
                    "-C",
                    f"int-overflow={mode}",
                    "-o",
                    binary,
                ]
            _, cost = measured(folder, timer, build)
            raw, _ = perform(folder, timer, [binary])
            info = image(raw, truth)
            entry = data["builds"][key] = {
                "compiler": digest(compiler),
                "compile": cost,
                "executable": describe(binary),
                "image": info,
            }
            print(key, "exact" if info["exact"] else "excluded", flush=True)
            if not info["exact"]:
                if name == "codon":
                    continue
                raise ValueError(f"{key} produced an incorrect image {info}")
            commands[key] = [binary]
    # Reverse alternate rounds so neither candidate always runs first.
    for index in range(opts.rounds):
        sample = {}
        for key in reversed(commands) if index % 2 else commands:
            raw, metrics = perform(folder, timer, commands[key])
            if raw != truth:
                raise ValueError(f"{key} changed output during timing")
            sample[key] = metrics
        data["rounds"].append(sample)
    for key, command in commands.items():
        entry = data["builds"][key]
        entry["medians"] = {
            field: statistics.median(row[key][field] for row in data["rounds"])
            for field in data["rounds"][0][key]
        }
        if opts.callgrind:
            entry["callgrind"] = profile(folder, command, truth)
    return data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("root", "codon", "compiler", "clang", "timer", "before", "output"):
        parser.add_argument(f"--{name}", required=name != "before", type=Path)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--small", action="store_true")
    parser.add_argument("--callgrind", action="store_true")
    args = parser.parse_args()
    if len(os.sched_getaffinity(0)) != 1 or args.rounds < 2 or args.rounds % 2:
        parser.error("Use one logical CPU and a positive even number of rounds")
    with tempfile.TemporaryDirectory(prefix="imre-chaos-") as work:
        result = run(args, Path(work))
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
