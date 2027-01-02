"""Compare complete direct, object-miss and object-hit builds on real tests."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import runpy
import statistics
import subprocess
import tempfile
import textwrap
import time

TESTS = Path(__file__).resolve().parents[2] / "tests" / "rewrite" / "native.py"
SAMPLES = (
    "class-loop",
    "choice-bounds-loop",
    "generator-throw",
    "delegate-sequences",
    "delegate-send",
    "delegate-zip",
    "delegate-empty-only",
    "format-list-nested",
    "inline-cross-shape-copy",
    "float-compensation",
)


def build(opts, root, name, level, policy, state, source):
    # Use fresh paths. Reuse must depend on the emitted bytes, including
    # any source locations that would be observable in a mapped build.
    with tempfile.TemporaryDirectory(dir=root) as td:
        entry = Path(td) / "test.py"
        binary = Path(td) / "program"
        entry.write_text(source)
        flags = ["--no-cache"] if state == "direct" else ["--cache-dir", root]
        start = time.perf_counter_ns()
        proc = subprocess.run(
            [
                opts.compiler,
                "build",
                entry,
                "--quiet",
                "--clang",
                opts.clang,
                "--ubsan",
                "--opt-level",
                level,
                "-C",
                "int-overflow=" + policy,
                "-o",
                binary,
                *flags,
            ],
            capture_output=True,
            env=dict(os.environ, IMRE_TIMINGS="1"),
            text=True,
            timeout=90,
        )
        us = (time.perf_counter_ns() - start) // 1000
        actual = re.findall(r"^native_cache=(\w+)", proc.stderr, re.M)
        if proc.returncode or actual != ([] if state == "direct" else [state]):
            raise ValueError((name, state, level, policy, proc.stderr))
        timings = dict(
            (label, int(n)) for label, n in re.findall(r"(\w+)_us=(\d+)", proc.stderr)
        )
        return {
            "wall": us,
            "native": timings["native"],
            "lookup": timings.get("cache_lookup"),
            "publish": timings.get("cache_publish"),
            "link": timings.get("native_link"),
            "sha256": sha256(binary.read_bytes()).hexdigest(),
        }


def run(opts):
    if opts.rounds < 1:
        raise ValueError("at least one round is required")
    sources = runpy.run_path(str(TESTS))["SAME"]
    report = {
        "compiler": sha256(opts.compiler.read_bytes()).hexdigest(),
        "clang": subprocess.check_output(
            [opts.clang, "--version"], text=True
        ).splitlines()[0],
        "affinity": sorted(os.sched_getaffinity(0)),
        "unit": "us",
        "samples": {
            n: sha256(textwrap.dedent(sources[n]).encode()).hexdigest() for n in SAMPLES
        },
        "rows": [],
    }
    rows = report["rows"]
    for r in range(opts.rounds):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for i, name in enumerate(SAMPLES):
                for level in ("0", "3"):
                    for mode in ("python", "wrap64"):
                        order = ["miss", "hit"]
                        order.insert(0 if (r + i) % 2 else 2, "direct")
                        samples = {
                            state: build(
                                opts,
                                root,
                                name,
                                level,
                                mode,
                                state,
                                textwrap.dedent(sources[name]),
                            )
                            for state in order
                        }
                        hashes = {s.pop("sha256") for s in samples.values()}
                        if len(hashes) != 1:
                            raise ValueError(
                                ("different executables", name, level, mode)
                            )
                        rows.append(
                            {
                                "round": r,
                                "case": name,
                                "level": level,
                                "policy": mode,
                                "sha256": hashes.pop(),
                                **samples,
                            }
                        )
        print(f"round {r + 1} completed, {len(rows)} matching triples", flush=True)
    opts.output.write_text(json.dumps(report, separators=(",", ":")) + "\n")
    for level in ("0", "3", None):
        chosen = [r for r in rows if level is None or r["level"] == level]
        print(
            level or "both",
            {
                k: statistics.median(r[k]["wall"] for r in chosen)
                for k in ("direct", "miss", "hit")
            },
            sum(r["hit"]["wall"] < r["direct"]["wall"] for r in chosen),
            "of",
            len(chosen),
            "hits faster",
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--rounds", type=int, default=2)
    parser.add_argument("--output", type=Path, required=True)
    run(parser.parse_args())
