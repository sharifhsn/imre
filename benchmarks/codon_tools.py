"""Compare prebuilt native catalog and conformance programs against CPython.

Use the same input preparation and entry points as native_tools_benchmark.py.
Include the zero-round preload controls and both output formats for unchanged
diagnostics. The recorded interval is the lifetime of a fresh process.
"""

import argparse
import gzip
import hashlib
import json
import os
import platform
import runpy
import statistics
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CATALOG = ROOT / "examples/python_catalog/sample/python-build-standalone.ndjson.gz"
SENTINEL = b"replace this previous complete report\n"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def core_cases(text, inputs, rounds):
    for label, path in (("plain", text), ("gzip", CATALOG)):
        yield f"catalog-{label}", "python_catalog", False, [path]
    for n in (0, rounds):
        yield f"catalog-compute-{n}", "python_catalog", True, [str(n), text]
    for kind, old in (("changed", "old.json"), ("unchanged", "new.json")):
        for fmt in ("github", "diff"):
            args = [
                "--manifest",
                inputs / "manifest.json",
                "--old",
                inputs / old,
                "--new",
                inputs / "new.json",
                "--format",
                fmt,
            ]
            for n in (None, 0, rounds):
                label = f"conformance-{kind}-{fmt}"
                extra = []
                if n is not None:
                    label += f"-compute-{n}"
                    extra = ["--rounds", str(n)]
                yield (
                    label,
                    "conformance_report",
                    n is not None,
                    [*args, *extra],
                )


@dataclass(frozen=True)
class Case:
    label: str
    binary: str
    argv: list
    oracle: list
    report: bool = True
    validate_only: bool = False
    expected: bytes | None = None
    samples: int | None = None


BENCH = ROOT / "benchmarks"
APP = ROOT / "examples/conformance_report"
SECTIONS = (
    "core",
    "streams",
    "reports",
    "grouping",
    "scanner",
    "classification",
    "live",
)


def checked(path, expected, record):
    data = path.read_bytes()
    actual = digest(data)
    if actual != expected:
        raise ValueError(f"changed input {path}, got {actual}")
    record[str(path)] = actual
    return data


def streams(directory, record):
    metadata = json.loads((directory / "inputs.json").read_bytes())
    expected = checked(
        directory / "expected.json", metadata["expected"]["sha256"], record
    )
    if metadata["provenance"] != json.loads(
        (CATALOG.parent / "provenance.json").read_bytes()
    ):
        raise ValueError("unexpected catalog source")
    for kind, suffix in (("plain", ""), ("gzip", ".gz")):
        path = directory / ("10x.ndjson" + suffix)
        checked(path, metadata["inputs"]["10x-" + kind]["sha256"], record)
        yield Case(
            "catalog-10x-" + kind,
            "python_catalog",
            [path],
            ["-m", "python_catalog"],
            expected=expected,
        )


def panels(directory, sections, record):
    metadata = json.loads((directory / "provenance.json").read_bytes())
    for scale in (1, 10):
        for state in ("changed", "unchanged"):
            name = f"{scale}x/{state}"
            files = []
            for role in ("manifest", "old", "new"):
                path = directory / name / (role + ".json")
                checked(path, metadata["panels"][name]["inputs"][role], record)
                files.append(path)
            if "grouping" in sections:
                driver = [BENCH / "conformance_grouping_upstream.py"]
                for mode in ("dump", "aliases"):
                    yield Case(
                        f"{name}-{mode}",
                        "conformance_report-grouping",
                        [mode, *files, "1"],
                        driver,
                        report=False,
                        validate_only=True,
                    )
                if state == "changed":
                    counts = (32, 512, 16) if scale == 1 else (8, 64, 4)
                    for mode, count in zip(
                        ("group", "equivalent", "files"), counts, strict=True
                    ):
                        for n in (0, count):
                            yield Case(
                                f"{name}-{mode}-{n}",
                                "conformance_report-grouping",
                                [mode, *files, str(n)],
                                driver,
                                report=False,
                            )
            if "reports" in sections:
                base = ["--manifest", files[0], "--old", files[1], "--new", files[2]]
                for fmt in ("github", "diff"):
                    label = name + "-" + fmt
                    argv = [*base, "--format", fmt]
                    driver = [APP / "original.py"]
                    if state == "unchanged":
                        yield Case(
                            label + "-compact", "conformance_report", argv, driver
                        )
                    full = [*argv, "--force-summary-table"]
                    yield Case(label, "conformance_report", full, driver)
                    if state == "changed" and fmt == "github":
                        for n in (0, 5 if scale == 1 else 2):
                            yield Case(
                                f"{label}-compute-{n}",
                                "conformance_report-compute",
                                [*full, "--rounds", str(n)],
                                [*driver, "--compute"],
                            )


def isolated(args, directory, record):
    # Retain the suite's revision, capture and source guards and the complete
    # upstream transcripts. Only the checksum calls enter the timing table.
    fixture = runpy.run_path(str(BENCH / "conformance_regex_benchmark.py"))
    for mode in ("scanner", "classification", "entries"):
        binary = "classification" if mode == "entries" else mode
        if binary not in args.sections:
            continue
        work = directory / mode
        work.mkdir()
        prepared = fixture["prepare"](work, args.inputs, mode)
        for name, data in prepared["fixtures"].items():
            argv = (
                [Path(data["input"]["path"])]
                if mode == "scanner"
                else list(map(Path, data["arguments"]))
            )
            if mode == "entries":
                argv.insert(0, "--entries")
            captured = data["capture_oracle"]
            target = checked(Path(captured["path"]), captured["sha256"], record)
            commands = [BENCH / ("conformance_" + binary + "_upstream.py")]
            native = "conformance_report-" + binary
            yield Case(
                f"{mode}-{name}-dump",
                native,
                [*argv, "1", "dump"],
                commands,
                report=False,
                validate_only=True,
                expected=target,
            )
            if name == "corpus":
                for n in (0, 64):
                    count = data["matches"] * n if mode == "scanner" else data["cases"]
                    expected = f"{count} {data['checksum'] * n}\n".encode()
                    yield Case(
                        f"{mode}-{n}",
                        native,
                        [*argv, str(n), "checksum"],
                        commands,
                        report=False,
                        expected=expected,
                    )


def cases(args, directory, record):
    if "core" in args.sections:
        text = directory / "catalog.ndjson"
        text.write_bytes(gzip.decompress(CATALOG.read_bytes()))
        for label, app, compute, argv in core_cases(text, args.inputs, args.rounds):
            binary = app + ("-compute" if compute else "")
            module = app + (".compute" if compute else "")
            yield Case(label, binary, argv, ["-m", module])
    if "streams" in args.sections:
        yield from streams(args.streams, record)
    if {"reports", "grouping"}.intersection(args.sections):
        yield from panels(args.panels, args.sections, record)
    if {"scanner", "classification"}.intersection(args.sections):
        yield from isolated(args, directory, record)
    if "live" in args.sections:
        suite, old, new = args.live
        for path in (old, new):
            record[str(path)] = digest(path.read_bytes())
        revision = subprocess.check_output(
            ["git", "-C", suite, "rev-parse", "HEAD"], text=True
        ).strip()
        if (
            revision
            != json.loads((args.inputs / "manifest.json").read_bytes())[
                "suite_revision"
            ]
        ):
            raise ValueError("live checkout differs from captured inputs")
        for state, before in (("changed", old), ("unchanged", new)):
            for fmt in ("github", "diff"):
                flags = [
                    "--suite",
                    suite,
                    "--old-ty",
                    before,
                    "--new-ty",
                    new,
                    "--timeout",
                    "120",
                    "--format",
                    fmt,
                ]
                for force in (True, False) if state == "unchanged" else (True,):
                    label = f"live-{state}-{fmt}" + ("" if force else "-compact")
                    yield Case(
                        label,
                        "conformance_report",
                        flags + (["--force-summary-table"] if force else []),
                        [APP / "original_live.py"],
                        samples=args.live_samples,
                    )


def execute(command, directory, report, env):
    if report is not None:
        report.write_bytes(SENTINEL)
    start = time.perf_counter_ns()
    result = subprocess.run(
        command,
        cwd=directory,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        check=True,
    )
    elapsed = time.perf_counter_ns() - start
    if result.stderr:
        raise ValueError(f"{command[0]} wrote to stderr: {result.stderr[-1000:]!r}")
    data = b"" if report is None else report.read_bytes()
    if data == SENTINEL:
        raise ValueError(f"{command[0]} did not replace the report")
    return (result.stdout, data), elapsed


def compare(args, directory, result):
    env = dict(
        os.environ,
        PYTHONPATH=os.pathsep.join(str(ROOT / path) for path in ("stdlib", "examples")),
        PYTHONNOUSERSITE="1",
        PYTHONDONTWRITEBYTECODE="1",
        PYTHONHASHSEED="0",
        OMP_NUM_THREADS="1",
        RAYON_NUM_THREADS="1",
        CODON_PYTHON="/nonexistent/imre-native-codon-libpython.so",
    )
    for case in cases(args, directory, result["sha256"]):
        label, binary = case.label, case.binary
        path = directory / "report" if case.report else None
        argv = list(case.argv)
        if case.report:
            if binary.startswith("conformance_report"):
                argv.append("--output")
            argv.append(path)
        commands = {
            name: [location / binary, *argv]
            for name, location in (("imre", args.imre), ("codon", args.codon))
        }
        for item in (*case.oracle, *case.argv, *(cmd[0] for cmd in commands.values())):
            if (
                isinstance(item, Path)
                and item.is_file()
                and str(item) not in result["sha256"]
            ):
                result["sha256"][str(item)] = digest(item.read_bytes())
        oracle = [sys.executable, *case.oracle, *argv]
        expected, _ = execute(oracle, directory, path, env)
        if case.expected is not None and case.expected != expected[int(case.report)]:
            raise ValueError(f"{label} CPython disagrees with the prepared oracle")
        samples = {engine: [] for engine in commands}
        count = case.samples or args.samples
        for n in range(-1, 0 if case.validate_only else count):
            for name in commands if n < 0 or n % 2 == 0 else reversed(commands):
                actual, elapsed = execute(commands[name], directory, path, env)
                if actual != expected:
                    raise ValueError(
                        f"{label} {name} differs from CPython in round {n}"
                    )
                if n >= 0:
                    samples[name].append(elapsed)
        if case.validate_only:
            result["validation"][label] = digest(expected[0])
            print(label, "verified", flush=True)
            continue
        medians = {k: statistics.median(v) for k, v in samples.items()}
        result["cases"][label] = {
            "binary": binary,
            "arguments": list(map(str, argv)),
            "report_sha256": digest(expected[1]),
            "bytes": len(expected[1]),
            "stdout_sha256": digest(expected[0]),
            "samples_ns": samples,
            "median_ns": medians,
        }
        print(label, {k: round(v / 1e6, 3) for k, v in medians.items()}, flush=True)
        save(args.output, result)


def save(output, result):
    temporary = output.with_suffix(output.suffix + ".tmp")
    temporary.write_text(json.dumps(result, indent=2) + "\n")
    temporary.replace(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("imre", "codon", "inputs", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--samples", type=int, default=8)
    parser.add_argument(
        "--live-samples", type=int, help="override --samples for live analyzer runs"
    )
    parser.add_argument("--rounds", type=int, default=4)
    parser.add_argument("--sections", nargs="+", choices=SECTIONS, default=["core"])
    parser.add_argument("--panels", type=Path)
    parser.add_argument("--streams", type=Path)
    parser.add_argument(
        "--live", type=Path, nargs=3, metavar=("SUITE", "OLD_TY", "NEW_TY")
    )
    args = parser.parse_args()
    for section in args.sections:
        if section in ("reports", "grouping") and not args.panels:
            parser.error(f"{section} requires --panels")
        if section in ("streams", "live") and not getattr(args, section):
            parser.error(f"{section} requires --{section}")
    if args.panels:
        args.panels = args.panels.resolve(strict=True)
    if args.streams:
        args.streams = args.streams.resolve(strict=True)
    if args.live:
        args.live = [path.resolve(strict=True) for path in args.live]
    counts = (args.samples, args.live_samples)
    if any(n <= 0 or n % 2 for n in counts if n is not None) or args.rounds < 1:
        parser.error("choose a positive even sample count and positive compute rounds")
    if args.output.exists():
        parser.error("choose a new output file")
    os.sched_setaffinity(0, {args.cpu})
    args.imre = args.imre.resolve(strict=True)
    args.codon = args.codon.resolve(strict=True)
    args.inputs = args.inputs.resolve(strict=True)
    files = [
        Path(__file__),
        CATALOG,
        *(args.inputs / name for name in ("manifest.json", "old.json", "new.json")),
    ]
    result = {
        "cpu": args.cpu,
        "platform": platform.platform(),
        "python": sys.version,
        "sha256": {str(path): digest(path.read_bytes()) for path in files},
        "timing": "Fresh-process wall time, one discarded warmup, alternating order",
        "samples": args.samples,
        "live_samples": args.live_samples or args.samples,
        "validation": {},
        "complete": False,
        "sections": args.sections,
        "cases": {},
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="imre-codon-") as tmp:
        compare(args, Path(tmp).absolute(), result)
    result["complete"] = True
    save(args.output, result)


if __name__ == "__main__":
    main()
