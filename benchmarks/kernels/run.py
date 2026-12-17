"""Compare native kernels against CPython and optimized Rust on Linux."""

import argparse
import json
import platform
import runpy
import subprocess
import sys
import tempfile
from datetime import UTC, datetime
from hashlib import sha256
from itertools import permutations
from pathlib import Path
from statistics import median
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
shared = SimpleNamespace(**runpy.run_path(str(HERE.parent / "benchmark.py")))
PY = HERE / "workload.py"
RS = HERE / "workload.rs"
ORDERS = list(permutations(("cpython", "imre", "rust")))
SCANS = (
    ("indexed", "indexed_len", "iterated"),
    ("count_indexed", "count_iterated"),
)
FRESH = ("frequency_fresh", "frequency_fresh_split")
POPULATE = ("populate", "populate_comp")
MASKED = ("masked", "masked_commuted")


def groups(smoke):
    """Keep equivalent spellings together for interleaved timing and parity."""
    yield ("startup",), 0, 0
    for factor in (1, 2, 4):
        yield ("long_keys",), 512 * factor, (4 if smoke else 65_536) * factor
    yield ("frequency",), 4096, 2 if smoke else 512
    yield ("frequency_unique",), 128 if smoke else 32_768, 8 if smoke else 64
    for kernels in (("frequency_unique",), FRESH, POPULATE):
        yield kernels, 4100 if smoke else 262_144, 1
    variants = (*POPULATE, "populate_temp", "populate_helper", "populate_while")
    yield variants, 17 if smoke else 1_048_576, 1
    for size in (4, 1024 if smoke else 32_768):
        yield ("churn",), size, 32 if smoke else 65_536
    yield ("churn",), 4, 128 if smoke else 1_048_576
    yield ("window",), 32 if smoke else 8192, 128 if smoke else 262_144
    yield ("mixed_mutation",), 32 if smoke else 8192, 128 if smoke else 262_144
    yield ("sparse_edits",), 256 if smoke else 1_048_576, 8 if smoke else 4096
    for bins in (1, 256):
        yield ("histogram",), bins, 2 if smoke else 512
    for kernels in SCANS:
        yield kernels, 128 if smoke else 65_536, 2 if smoke else 64
    yield SCANS[0], 256 if smoke else 4_194_304, 1
    for kernels in (MASKED, ("masked_xor", "masked_xor_split")):
        yield kernels, 12345, 37 if smoke else 4_194_304


def summary(values):
    return {
        "samples_ns": values,
        "median_ns": {name: median(ns) for name, ns in values.items()},
    }


def measure_group(commands, group, samples, stdin=b"", expected=None, *, argv=None):
    kernels, size, rounds = group
    wall = {k: {name: [] for name in commands} for k in kernels}
    execution = {k: {name: [] for name in commands} for k in kernels}
    app = expected is not None
    if kernels[0] == "populate":
        expected = str(size * (size - 1) // 2)
    elif kernels[0] == "sparse_edits":
        expected = str(size * (size - 1) // 2 + rounds)
    # Where there is no independent oracle, use the first CPython warmup
    # for every spelling. Alternate directions to balance variant order.
    for n in range(-1, samples):
        order = ORDERS[max(0, n) % len(ORDERS)]
        for kernel in kernels if n < 0 or n % 2 == 0 else reversed(kernels):
            case = (kernel, size, rounds)
            args = (argv or []) if app else [kernel, str(size), str(rounds)]
            for name in order:
                result = shared.run(commands[name] + args, stdin, timeout=120)
                actual = result["stdout"]
                if not app:
                    actual, duration = actual.splitlines()
                    ns = int(duration)
                    if not 0 <= ns <= result["elapsed_ns"]:
                        raise ValueError(
                            f"{case} {name} invalid execution time: {ns} ns"
                        )
                    if n >= 0:
                        execution[kernel][name].append(ns)
                if expected is None:
                    expected = actual
                if actual != expected:
                    raise ValueError(
                        f"{case} {name} output mismatch: {actual[:100]!r} vs {expected[:100]!r}"
                    )
                if n >= 0:
                    wall[kernel][name].append(result["elapsed_ns"])
    for kernel in kernels:
        row = {
            "kernel": kernel,
            "size": size,
            "rounds": rounds,
            "checksum": sha256(expected.encode()).hexdigest() if app else int(expected),
            **summary(wall[kernel]),
        }
        if len(kernels) > 1:
            row["equivalent"] = kernels[0]
        if not app and kernel != "startup":
            row["execution"] = summary(execution[kernel])
        for label, stats in (("wall", row), ("execution", row.get("execution"))):
            if stats:
                display = "  ".join(
                    f"{name} {ns / 1e6:.2f} ms"
                    for name, ns in stats["median_ns"].items()
                )
                print(f"{kernel} {size} {rounds} {label}  {display}", flush=True)
        yield row


def measure(commands, case, samples, stdin=b"", expected=None, *, argv=None):
    name, size, rounds = case
    group = ((name,), size, rounds)
    return next(measure_group(commands, group, samples, stdin, expected, argv=argv))


def peak_rss(commands, case):
    args = [case["kernel"], str(case["size"]), str(case["rounds"]), "--rss"]
    peaks = {}
    for name, command in commands.items():
        result = shared.run(command + args, b"", timeout=120)
        checksum, _, line = result["stdout"].splitlines()
        field, kib, unit = line.split()
        if (
            int(checksum) != case["checksum"]
            or field != "VmHWM:"
            or unit != "kB"
            or int(kib) <= 0
        ):
            raise ValueError(
                f"{args} {name} invalid memory probe: {result['stdout']!r}"
            )
        peaks[name] = int(kib)
    return peaks


def planner(args):
    validator = HERE.parent / "dependency_validate.py"
    app = SimpleNamespace(**runpy.run_path(str(validator)))
    imre, rust = (path.resolve(strict=True) for path in args.planner)
    size = 32 if args.smoke else 8192
    tasks = app.make_workload(size, seed=42)
    lookup = tasks[size // 2].name
    stdin = app.input_text(tasks, lookup).encode()
    commands = {
        "cpython": app.python_command(sys.executable),
        "imre": [imre],
        "rust": [rust],
    }
    case = measure(
        commands,
        ("dependency_planner", size, 1),
        args.samples,
        stdin,
        app.expected_output(tasks, lookup),
    )
    reference = HERE.parent / "reference/dependency_planner"
    sources = [
        validator,
        *app.package_sources(),
        reference / "src/main.rs",
        reference / "Cargo.lock",
        reference / "Cargo.toml",
        reference / "build.py",
    ]
    case["sources"] = {
        str(p.relative_to(shared.ROOT)): shared.sha256(p) for p in sources
    }
    case["input_sha256"] = sha256(stdin).hexdigest()
    case["binaries"] = {"imre": shared.sha256(imre), "rust": shared.sha256(rust)}
    return case


def output(*command):
    return subprocess.check_output(command, text=True).strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", default="target/release/imre")
    parser.add_argument(
        "--runtime", type=Path, default="target/release/libimre_runtime.a"
    )
    parser.add_argument("--clang", default="clang-18")
    parser.add_argument(
        "--planner",
        type=Path,
        nargs=2,
        metavar=("IMRE", "RUST_I64"),
        help="also measure the prebuilt dependency planners",
    )
    parser.add_argument(
        "--applications",
        action="store_true",
        help="build and measure routing and source search",
    )
    parser.add_argument(
        "--cpu", type=int, help="Linux CPU to pin (default: first allowed)"
    )
    parser.add_argument(
        "--samples", type=shared.positive_int, default=6, help="multiple of six"
    )
    parser.add_argument(
        "--smoke", action="store_true", help="use tiny inputs for correctness only"
    )
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.samples % len(ORDERS):
        parser.error("--samples must be a multiple of six")
    if sys.implementation.name != "cpython":
        parser.error("run the harness under the reference CPython interpreter")
    if args.output.exists():
        parser.error("--output must be a new file")

    compiler = shared.executable(args.compiler)
    runtime = args.runtime.resolve(strict=True)
    clang = shared.executable(args.clang)
    python = json.loads(output(sys.executable, "-I", "-c", shared.PYTHON_INFO))
    del python["executable"]
    report = {
        "date_utc": datetime.now(UTC).isoformat(),
        "git": {
            "revision": output("git", "-C", shared.ROOT, "rev-parse", "HEAD"),
            "dirty": bool(output("git", "-C", shared.ROOT, "status", "--porcelain")),
        },
        "platform": platform.platform(),
        "cpu": shared.pin_cpu(args.cpu),
        "tools": {
            "cpython": python,
            "imre": output(compiler, "--version"),
            "clang": output(clang, "--version").splitlines()[0],
            "rustc": output("rustc", "-vV"),
        },
        "sha256": {
            "compiler": shared.sha256(Path(compiler)),
            "runtime": shared.sha256(runtime),
            "python_source": shared.sha256(PY),
            "rust_source": shared.sha256(RS),
            "harness": shared.sha256(Path(__file__)),
            "timer": shared.sha256(HERE.parent / "benchmark.py"),
        },
        "smoke": args.smoke,
        "timing": "Fresh-process wall time including startup, setup, output and shutdown",
        "execution": "Kernel dispatch through return, including setup (time.time and Rust Instant)",
        "warmup_order": ORDERS[0],
        "sample_orders": ORDERS * (args.samples // len(ORDERS)),
    }
    with tempfile.TemporaryDirectory() as tmp:
        native = str(Path(tmp) / "native")
        rust = str(Path(tmp) / "rust")
        subprocess.run(
            [
                compiler,
                "build",
                PY,
                "--opt-level",
                "3",
                "--no-cache",
                "--runtime",
                runtime,
                "--clang",
                clang,
                "-o",
                native,
            ],
            check=True,
        )
        subprocess.run(["rustc", "--edition=2024", "-O", RS, "-o", rust], check=True)
        commands = {
            "cpython": [sys.executable, "-I", str(PY)],
            "imre": [native],
            "rust": [rust],
        }
        report["cases"] = [
            row
            for group in groups(args.smoke)
            for row in measure_group(commands, group, args.samples)
        ]
        for case in report["cases"]:
            if case.get("equivalent") == "populate" or case["kernel"] in (
                "window",
                "churn",
                "mixed_mutation",
                "sparse_edits",
            ):
                case["peak_rss_kib"] = peak_rss(commands, case)
    for case in report["cases"]:
        if (
            not args.smoke
            and "execution" in case
            and min(case["execution"]["median_ns"].values()) <= 0
        ):
            raise ValueError(f"{case['kernel']} is below clock resolution")
    if args.planner:
        report["cases"].append(planner(args))
    if args.applications:
        apps = runpy.run_path(str(HERE / "applications.py"))
        report["cases"].extend(apps["applications"](args, measure, shared))
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open("x") as stream:
        json.dump(report, stream, indent=2)
        stream.write("\n")


if __name__ == "__main__":
    main()
