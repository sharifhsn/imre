"""Compare the four source CLI operations in the pinned latency catalogue."""

import argparse
import hashlib
import json
import os
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace

from codon_compare import (
    codon_flags,
    codon_identity,
    native_apis,
    normalize_continuations,
    reference_build,
    suite,
)

ENGINES = ("imre", "codon")


def run_round(args, job, work, source, entries, order):
    """Exercise the same path and source edit, including the observable new line."""
    original = source.read_bytes()
    results = {}
    try:
        for engine in order:
            (work / "cold").unlink(missing_ok=True)
            source.write_bytes(entries[engine])
            is_codon = engine == "codon"
            options = SimpleNamespace(
                compiler=args.codon if is_codon else args.compiler,
                samples=1,
            )
            flags = (
                codon_flags(args)
                if is_codon
                else ["--quiet", "--opt-level", "3", "--runtime", args.runtime]
            )
            observations = suite.measure_latency(
                options, job, work, source, flags, codon=is_codon, timeout=args.timeout
            )
            if source.read_bytes() != entries[engine]:
                raise ValueError(f"{engine} left the source edited")
            results[engine] = {op: value for op, [value] in observations.items()}
    finally:
        source.write_bytes(original)
    return results


def compare(args, spec, work, cache, case, save):
    source = suite.stage_source(spec, work, cache)
    name = spec["name"]
    original = source.read_bytes()
    entries = dict.fromkeys(ENGINES, original)
    case["source"] = spec["source"]
    case["source_sha256"] = suite.sha256(source)
    if case["source_sha256"] != spec["sha256"]:
        raise ValueError(f"unexpected source for {name}")
    # The untimed probe records original support. Every timed build is fresh.
    probe = work / "probe"
    case["probe"] = reference_build(args, spec, source, source, work, None, probe)
    probe.unlink(missing_ok=True)
    if case["probe"]["returncode"]:
        if not case["probe"]["diagnostic"] or case["probe"]["returncode"] != 1:
            raise ValueError(f"failed to probe Codon on {name}")
        if name not in ("cmake", "systemd", "verkko"):
            case["excluded"] = "Codon build failed"
            return
        with tempfile.TemporaryDirectory() as folder:
            adapted = Path(folder) / source.name
            adapted.write_text(native_apis(name, original.decode()))
            case["codon_literal_continuations_removed"] = normalize_continuations(
                adapted, required=False
            )
            entries["codon"] = adapted.read_bytes()
    case["codon_entry_sha256"] = hashlib.sha256(entries["codon"]).hexdigest()
    job = next(
        job for job in suite.workloads.prepare(spec, work, cache) if job.name == name
    )
    suite.invoke(job, [sys.executable, "-I", source], work, timeout=args.timeout)
    case["outputs"] = job.outputs
    case["orders"] = []
    case["samples"] = []
    for index in range(args.samples):
        order = ENGINES if index % 2 == 0 else ENGINES[::-1]
        print(name, index + 1, *order, flush=True)
        row = run_round(args, job, work, source, entries, order)
        case["samples"].append(row)
        case["orders"].append(list(order))
        save()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("compiler", "runtime", "codon", "cache", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument(
        "--codon-builds", type=Path, help="Use only to verify the untimed probe"
    )
    parser.add_argument(
        "--codon-quick",
        action="store_true",
        help="Use Codon's -release-quick for the probe and all timed invocations",
    )
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--samples", type=int, default=6)
    parser.add_argument("--timeout", type=float, default=1800)
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    if args.samples < 2 or args.samples % 2 or args.timeout <= 0:
        parser.error("use an even positive sample count and a positive timeout")
    if args.output.exists():
        parser.error("choose a new output file")
    for option in ("compiler", "runtime", "codon"):
        setattr(args, option, getattr(args, option).resolve(strict=True))
    os.environ.pop("CODON_PATH", None)
    os.environ["CODON_PYTHON"] = "/nonexistent/imre-native-codon-libpython.so"
    specs = {s["name"]: s for s in suite.catalogue()[0] if s["name"] in suite.LATENCY}
    if set(specs) != suite.LATENCY:
        raise ValueError("incomplete latency catalogue")
    inputs = [
        args.compiler,
        args.runtime,
        args.codon,
        Path(__file__),
        *(args.codon.parent.parent / "lib/codon").glob("libcodon*.so"),
        *suite.HERE.glob("*.py"),
        suite.HERE / "workloads.toml",
    ]
    tools = args.compiler.parent / "imre-toolchain"
    if tools.is_dir():
        inputs.extend(
            p
            for d in ("bin", "lib", "link")
            for p in (tools / d).glob("*")
            if p.is_file()
        )
    else:
        inputs.append(Path(suite.executable("clang-18")))
    hashes = {str(p): suite.sha256(p) for p in inputs}
    args.codon_identity = codon_identity(args, hashes)
    cache = suite.Cache(args.cache.resolve(), args.offline)
    report = {
        "cpu": suite.pin_cpu(args.cpu),
        "samples": args.samples,
        "selected": sorted(specs),
        "codon_identity": args.codon_identity,
        "sha256": hashes,
        "cases": {},
        "complete": False,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)

    def save():
        args.output.write_text(json.dumps(report, indent=2) + "\n")

    for name in sorted(specs):
        case = report["cases"][name] = {}
        with tempfile.TemporaryDirectory() as temporary:
            compare(args, specs[name], Path(temporary), cache, case, save)
        save()
    if hashes != {str(p): suite.sha256(p) for p in inputs}:
        raise ValueError("changed input during latency test")
    report["complete"] = True
    save()


if __name__ == "__main__":
    main()
