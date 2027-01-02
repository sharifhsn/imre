"""Pair fresh-process analysis of a safe-mode import and formatting probe.

The probe is expected to fail at incomplete compiler revisions. Compare the
actual facts and diagnostics as well as recording timing and peak RSS. Run
from Linux with CPython 3.14 and a self-contained, source-only Black install.
"""

import argparse
import hashlib
import json
import os
import platform
import re
import statistics
import subprocess
import sys
import time
from collections import Counter
from pathlib import Path

ENTRY = Path(__file__).with_name("black_entry.py").resolve()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def fingerprint(site):
    sources = hashlib.sha256()
    paths = sorted(site.rglob("*.py"))
    for file in paths:
        sources.update(file.relative_to(site).as_posix().encode() + b"\0")
        sources.update(hashlib.sha256(file.read_bytes()).digest())
    return {
        "source_files": len(paths),
        "source_digest": sources.hexdigest(),
        "distributions": sorted(p.stem for p in site.glob("*.dist-info")),
    }


def reference(site):
    proc = subprocess.run(
        [
            sys.executable,
            "-IBS",
            "-c",
            "import runpy,sys; sys.path.insert(0,sys.argv[1]); runpy.run_path(sys.argv[2],run_name='__main__')",
            site,
            ENTRY,
        ],
        capture_output=True,
        check=True,
        timeout=30,
    )
    if proc.stdout != b"x = 1\n\n":
        raise ValueError(f"Unexpected Black output: {proc.stdout!r}")
    return proc.stdout.decode()


def value_inventory(facts, summary):
    """Compare value rows even when block splitting changes issue counts.

    Normalize a cloned body by declaration ID and clone ordinal per declaration.
    These keys are meaningful only if definition and value numbering are stable.
    This is an inventory of observations, never a proof of equivalence.
    """
    versions = {}
    copies = Counter()
    for clone, source in re.findall(rb"^version (\d+) of (\d+)$", facts, re.MULTILINE):
        copies[source] += 1
        versions[clone] = (source, copies[source])

    bodies = blocks = rows = guards = 0
    missing = []
    unknown = []
    body = None
    for line in facts.splitlines():
        if line.startswith(b"fn "):
            bodies += 1
            _, index, rest = line.split(b" ", 2)
            source, ordinal = versions.get(index, (index, 0))
            body = (int(source), ordinal, rest.partition(b" -> ")[0].decode())
        elif line.startswith(b"  BlockId("):
            blocks += 1
        elif line.startswith(b"    Value("):
            rows += 1
            value, marker, fact = line.strip().partition(b" -> Fact { kinds: ")
            if not marker or body is None:
                raise ValueError("unrecognized analysis row")
            guards += b") Matches(Function(" in value
            if fact.startswith((b"Empty,", b"Unknown,")):
                group = missing if fact.startswith(b"Empty,") else unknown
                v, operation = value.split(b" ", 1)
                group.append(
                    (*body, int(v[6:-1]), operation.partition(b" [")[0].decode())
                )
    expected = re.search(r"live=(\d+)/\d+ blocks=(\d+)", summary)
    if (
        not expected
        or (bodies, blocks) != tuple(map(int, expected.groups()))
        or not rows
    ):
        raise ValueError((bodies, blocks, rows, summary))
    return {
        "rows": rows,
        "function_guards": guards,
        "bottom": len(missing),
        "bottom_keys": digest(json.dumps(sorted(missing)).encode()),
        "unbounded": len(unknown),
        "unbounded_keys": digest(json.dumps(sorted(unknown)).encode()),
    }


def probe(opts, compiler, dump):
    cmd = [
        opts.time,
        "-f",
        "graph_rss_kib=%M",
        compiler,
        "analyze",
        ENTRY,
        "-I",
        opts.site,
    ]
    if opts.stdlib:
        cmd.extend(["--stdlib", opts.stdlib])
    if dump:
        cmd.append("--dump")
    start = time.perf_counter_ns()
    proc = subprocess.run(
        cmd,
        capture_output=True,
        env={**os.environ, "IMRE_TIMINGS": "1"},
        check=False,
        timeout=600,
    )
    wall = time.perf_counter_ns() - start
    summary = proc.stdout.splitlines()[-1:] or [b""]
    if not summary[0].startswith(b"analysis policy:") or proc.returncode not in (0, 1):
        raise ValueError((proc.returncode, proc.stderr[-500:]))
    stable, stats = summary[0].decode().split(" Statistics ")
    lines = (
        proc.stderr.replace(os.fsencode(opts.site), b"<site>")
        .replace(os.fsencode(ENTRY), b"<entry>")
        .splitlines()
    )
    if opts.stdlib:
        lines = [line.replace(os.fsencode(opts.stdlib), b"<stdlib>") for line in lines]
    diagnostics = sorted(line for line in lines if b": Imre: " in line)
    if int(stable.split("issues=")[1]) != len(diagnostics) or bool(
        proc.returncode
    ) != bool(diagnostics):
        raise ValueError((summary, proc.returncode, len(diagnostics)))
    measures = {
        k.decode(): int(v)
        for k, v in re.findall(
            rb"(frontend_us|verify_us|analysis_us|graph_rss_kib)=(\d+)", proc.stderr
        )
    }
    if len(measures) != 4:
        raise ValueError(measures)
    info = {"counts": stable, "diagnostics": digest(b"\n".join(diagnostics))}
    if dump:
        facts = proc.stdout[: proc.stdout.rfind(summary[0])]
        if not facts:
            raise ValueError("Missing analysis dump")
        info["dump"] = digest(facts)
        info["dump_bytes"] = len(facts)
        if opts.values:
            info["values"] = value_inventory(facts, stable)
    return {**measures, "wall_ns": wall}, stats, info, diagnostics


def diagnostic_changes(before, after):
    """Preserve both source locations and repeats from specialized bodies."""
    a, b = Counter(before), Counter(after)
    return {
        "distinct_before": len(a),
        "distinct_after": len(b),
        "unchanged_distinct": len(a.keys() & b.keys()),
        "disappeared": {line: a[line] for line in sorted(a.keys() - b.keys())},
        "appeared": {line: b[line] for line in sorted(b.keys() - a.keys())},
        "changed_multiplicity": {
            line: [a[line], b[line]]
            for line in sorted(a.keys() & b.keys())
            if a[line] != b[line]
        },
    }


def check_inputs(opts, builds, result):
    if opts.stdlib and result["stdlib"] != fingerprint(opts.stdlib):
        raise ValueError("standard library changed during measurement")
    if result["site"] != fingerprint(opts.site) or any(
        digest(c.read_bytes()) != result["compilers"][k] for k, c in builds.items()
    ):
        raise ValueError("input changed during measurement")
    if result["entry"] != digest(ENTRY.read_bytes()):
        raise ValueError("entry point changed during measurement")


def inventory(opts, builds, result):
    """One analysis per build. Make no timing or equivalence claims."""
    result["mode"] = "diagnostic inventory"
    del result["rounds"]
    messages = {}
    for label, compiler in builds.items():
        _, stats, info, diagnostics = probe(opts, compiler, opts.values)
        result["observations"][label] = {**info, "statistics": stats}
        messages[label] = [line.decode("utf-8") for line in diagnostics]
        print(label, info["counts"], flush=True)
    changes = diagnostic_changes(messages["before"], messages["after"])
    result["changes"] = changes
    check_inputs(opts, builds, result)
    opts.output.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    for group in ("appeared", "disappeared", "changed_multiplicity"):
        print(group, len(changes[group]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", required=True, type=Path)
    parser.add_argument("--after", required=True, type=Path)
    parser.add_argument("--site", required=True, type=Path)
    parser.add_argument("--stdlib", type=Path, help="CPython source library root")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--rounds", type=int, default=4)
    mode.add_argument(
        "--inventory",
        action="store_true",
        help="Record diagnostic changes once, without testing equivalence or timing",
    )
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--time", default="/usr/bin/time")
    parser.add_argument(
        "--values", action="store_true", help="Include normalized SSA rows in inventory"
    )
    opts = parser.parse_args()
    if opts.values and not opts.inventory:
        parser.error("--values requires --inventory")
    opts.site = opts.site.resolve()
    if opts.stdlib:
        opts.stdlib = opts.stdlib.resolve()
        if not (opts.stdlib / "ast.py").is_file():
            parser.error("expected CPython library with ast.py")
    if opts.rounds < 2 or opts.rounds % 2:
        parser.error("use a positive even number of rounds")
    builds = {"before": opts.before.resolve(), "after": opts.after.resolve()}
    result = {
        "site": fingerprint(opts.site),
        "entry": digest(ENTRY.read_bytes()),
        "reference": reference(opts.site),
        "compilers": {k: digest(v.read_bytes()) for k, v in builds.items()},
        "python": platform.python_version(),
        "cpu_affinity": sorted(os.sched_getaffinity(0)),
        "observations": {},
        "rounds": [],
    }
    if opts.stdlib:
        result["stdlib"] = fingerprint(opts.stdlib)
    if opts.inventory:
        inventory(opts, builds, result)
        return
    for k, c in builds.items():
        _, stats, info, _ = probe(opts, c, True)
        result["observations"][k] = {**info, "statistics": stats}
    for i in range(opts.rounds):
        batch = {}
        for k in reversed(builds) if i % 2 else builds:
            row, stats, info, _ = probe(opts, builds[k], False)
            checks = {**info, "statistics": stats}
            if any(result["observations"][k][name] != x for name, x in checks.items()):
                raise ValueError(f"Unstable result for {k} in round {i}")
            batch[k] = row
        result["rounds"].append(batch)
        print(i, {k: row["analysis_us"] for k, row in batch.items()}, flush=True)
    result["medians"] = {
        k: {
            metric: statistics.median(row[k][metric] for row in result["rounds"])
            for metric in result["rounds"][0][k]
        }
        for k in builds
    }
    before, after = result["observations"].values()
    result["equivalent"] = all(
        before[field] == after[field] for field in ("counts", "diagnostics", "dump")
    )
    check_inputs(opts, builds, result)
    opts.output.write_text(json.dumps(result, indent=2) + "\n")
    print(result["medians"])
    if not result["equivalent"]:
        raise SystemExit("Different facts or diagnostics")


if __name__ == "__main__":
    main()
