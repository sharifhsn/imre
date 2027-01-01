"""Check Codon's application sources with Imre and compare native binaries.

Use an unmodified Codon checkout, a matching installed compiler, and a new
output directory. Retain failed builds separately from valid timing rows.
"""

import argparse
import base64
import hashlib
import itertools
import json
import math
import os
import platform
import runpy
import subprocess
import sys
import time
from pathlib import Path
from statistics import median

from codon_native import resources
from codon_native.build_cache import cached_build, codon_identity

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
CODON_FLAGS = ["-release"]


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def revision(directory):
    return subprocess.check_output(
        ["git", "-C", directory, "rev-parse", "HEAD"], text=True
    ).strip()


def build(command, directory, name):
    result = subprocess.run(command, capture_output=True, cwd=directory, check=False)
    (directory / (name + ".log")).write_bytes(result.stdout + result.stderr)
    return {
        "command": list(map(str, command)),
        "returncode": result.returncode,
        "diagnostic": result.stderr.decode(errors="replace").splitlines()[:3],
    }


def build_reference(codon, source, folder, engine, cache, identity):
    binary = folder / engine

    def compile_binary():
        command = [codon, "build", *CODON_FLAGS, source, "-o", binary]
        return build(command, folder, engine)

    if not cache:
        return compile_binary()
    key = {
        "toolchain": identity,
        "script": source.name,
        "source": digest(source),
        "engine": engine,
    }
    return cached_build(cache / folder.name / engine, key, binary, compile_binary)


def run(command, cwd):
    image = cwd / "chaos.ppm"
    image.unlink(missing_ok=True)
    start = time.perf_counter_ns()
    result = subprocess.run(
        command, cwd=cwd, stdin=subprocess.DEVNULL, capture_output=True, check=True
    )
    elapsed = time.perf_counter_ns() - start
    if result.stderr:
        raise ValueError(result.stderr.decode(errors="replace")[-2000:])
    payload, _, duration = result.stdout.rstrip().rpartition(b"\n")
    seconds = float(duration)
    if not math.isfinite(seconds) or seconds <= 0 or seconds * 1e9 > elapsed:
        raise ValueError(f"invalid time {seconds} in {elapsed} ns")
    return (payload, digest(image) if image.exists() else None), (
        elapsed,
        round(seconds * 1e9),
    )


def oracle_key(source, args, input_digest):
    return {
        "source": digest(source),
        "cpython": digest(Path(sys.executable)),
        "version": sys.version,
        "input": input_digest,
        "args": ["{input}"] if input_digest else args,
    }


def reference(source, args, cwd, directory, input_digest):
    """Keep expensive, untimed CPython outputs across compiler iterations."""
    if directory is None:
        return run([sys.executable, "-I", source, *args], cwd)[0]
    directory.mkdir(exist_ok=True, parents=True)
    key = oracle_key(source, args, input_digest)
    path = directory / (cwd.name + ".json")
    if path.exists():
        saved = json.loads(path.read_text())
        if key != saved["key"]:
            raise ValueError(f"stale CPython oracle {path}")
        payload = base64.b64decode(saved["payload"], validate=True)
        if hashlib.sha256(payload).hexdigest() != saved["sha256"]:
            raise ValueError(f"damaged CPython oracle {path}")
        return payload, saved["image"]
    (payload, image), _ = run([sys.executable, "-I", source, *args], cwd)
    write_reference(path, key, payload, image)
    return payload, image


def write_reference(path, key, payload, image):
    data = {
        "key": key,
        "payload": base64.b64encode(payload).decode(),
        "sha256": hashlib.sha256(payload).hexdigest(),
        "image": image,
    }
    with path.open("x") as output:
        json.dump(data, output, indent=2)
        output.write("\n")


def time_case(
    commands, args, cwd, repeats, compare_application, expected, *, resource_samples=False
):
    if not any(expected):
        raise ValueError("no observable result to validate")
    engines = {
        name: [binary, *args] for name, binary in commands.items() if name != "python"
    }
    samples = {name: [] for name in engines}
    counters = {name: [] for name in engines}
    observed = {}
    orders = list(itertools.permutations(engines))
    for n in range(-1, repeats):
        for name in orders[max(0, n) % len(orders)]:
            # Keep scheduler probes outside both measured intervals.
            before = resources.snapshot() if resource_samples and n >= 0 else None
            result, durations = run(engines[name], cwd)
            if before is not None:
                counters[name].append(resources.delta(before, resources.snapshot()))
            if name not in observed:
                if result[1] != expected[1]:
                    raise ValueError(f"{name} produced a different image")
                if result[0] != expected[0]:
                    # Apply the checked-out suite's own numeric tolerances
                    # and line ordering. Record exact equality separately.
                    def lines(payload):
                        return sorted(
                            line.strip()
                            for line in payload.decode().splitlines()
                            if line.strip()
                        )

                    try:
                        compare_application(lines(expected[0]), lines(result[0]))
                    except AssertionError as exc:
                        raise ValueError(f"{name} differs from CPython: {exc}") from exc
                observed[name] = result[0]
            elif result[0] != observed[name] or result[1] != expected[1]:
                raise ValueError(f"{name} changed output across repetitions")
            if n >= 0:
                samples[name].append(durations)
    medians = {
        key: {
            engine: median(row[i] for row in rows) for engine, rows in samples.items()
        }
        for i, key in enumerate(("wall_ns", "execution_ns"))
    }
    return {
        "stdout_sha256": hashlib.sha256(expected[0]).hexdigest(),
        "native_stdout_sha256": {
            name: hashlib.sha256(data).hexdigest() for name, data in observed.items()
        },
        "byte_exact": {name: data == expected[0] for name, data in observed.items()},
        "image_sha256": expected[1],
        "samples_wall_execution_ns": samples,
        **({"resource_samples": counters} if resource_samples else {}),
        "orders": [orders[n % len(orders)] for n in range(repeats)],
        "median": medians,
    }


def prepare_input(source, folder, words, quick):
    """Match the source limits in Codon bench/refresh.py."""
    path = folder / ("words.txt" if words else "taq.txt")
    with source.open("rb") as stream, path.open("wb") as target:
        if words:
            data = stream.read(64 * 1024 if quick else 16 * 1024 * 1024)
            target.write(data.rsplit(b"\n", 1)[0] + b"\n")
        else:
            target.writelines(itertools.islice(stream, 20_000 if quick else 10_000_000))
    return path


def npbench_import(compiler, site, directory, catalogue):
    """Check the shared import in refresh.py's NPBench worker once."""
    work = directory / "npbench"
    work.mkdir()
    site = site.resolve(strict=True)
    init = (site / "numpy/__init__.py").resolve(strict=True)
    probe = work / "worker_import.py"
    probe.write_text("import numpy as np\n")
    # A missing or incompatible wheel cannot establish a compiler limitation.
    control = subprocess.check_output(
        [
            sys.executable,
            "-IB",
            "-c",
            (
                "import sys\nsys.path.insert(0, sys.argv[1])\nimport numpy as np\n"
                "print(np.__file__)\nprint(np.__version__)"
            ),
            site,
        ],
        text=True,
        cwd=work,
    )
    path, version = control.splitlines()
    if Path(path).resolve() != init:
        raise ValueError("CPython did not load the requested NumPy package")
    result = build([compiler, "check", "--extension-path", site, probe], work, "imre")
    if result["returncode"] not in (0, 1):
        raise RuntimeError(f"unexpected NumPy check failure: {result}")
    return {
        "kernels": [row["id"] for row in catalogue if row["suite"] == "npbench"],
        "worker_prefix": probe.read_text(),
        "version": version,
        "init_sha256": digest(init),
        "imre": result,
    }


def main():
    if not __debug__:
        raise RuntimeError("The upstream output validator requires Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("codon", "checkout", "output"):
        parser.add_argument("--" + key, required=True, type=Path)
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release/imre")
    parser.add_argument(
        "--runtime", type=Path, default=ROOT / "target/release/libimre_runtime.a"
    )
    parser.add_argument("--clang", default="clang-18")
    shared = runpy.run_path(str(HERE / "benchmark.py"))
    shared["link_options"](parser)
    parser.add_argument("--word-source", type=Path)
    parser.add_argument("--taq-source", type=Path)
    parser.add_argument(
        "--taq-as-words",
        action="store_true",
        help="use the ten-million-line TAQ input for word_count as in bench/run.sh",
    )
    parser.add_argument("--samples", type=int, default=6)
    parser.add_argument(
        "--omp-threads",
        type=int,
        default=1,
        help="OpenMP team size for loops without an explicit count (upstream sets 1)",
    )
    parser.add_argument(
        "--build-only",
        action="store_true",
        help="probe both builds without running them",
    )
    parser.add_argument(
        "--codon-builds",
        type=Path,
        help="save or reuse validated Codon build records in a trusted local directory",
    )
    parser.add_argument(
        "--oracles",
        type=Path,
        help="save or reuse trusted CPython outputs bound to source, interpreter and inputs",
    )
    parser.add_argument("--quick", action="store_true")
    parser.add_argument(
        "--resource-samples", action="store_true",
        help="Record child CPU, switches, faults, I/O and pinned Linux CPU steal time",
    )
    parser.add_argument(
        "--numpy-site",
        type=Path,
        help="check the NPBench worker import against this NumPy installation",
    )
    parser.add_argument("--only", nargs="+")
    args = parser.parse_args()
    if args.taq_as_words and (
        not args.taq_source or args.word_source or args.only != ["word_count"]
    ):
        parser.error(
            "--taq-as-words requires --only word_count and --taq-source without --word-source"
        )
    link_flags = shared["link_flags"](args, parser)
    if args.samples <= 0 or args.samples % 6:
        parser.error("use a positive multiple of six samples")
    if args.omp_threads < 1 or args.omp_threads > len(os.sched_getaffinity(0)):
        parser.error("choose a positive OpenMP team size within the CPU affinity")
    checkout = args.checkout.resolve(strict=True)
    compiler, runtime, codon = (
        p.resolve(strict=True) for p in (args.compiler, args.runtime, args.codon)
    )
    directory = args.output.resolve()
    directory.mkdir(parents=True)
    suite = runpy.run_path(str(checkout / "bench/refresh.py"))
    catalogue = suite["catalogue"]()
    cases = [c for c in catalogue if c["suite"] == "applications"]
    # Historical extra workload, no longer part of the public catalogue.
    cases.append(
        {
            "id": "sum",
            "arguments": [],
            "implementations": dict.fromkeys(("python", "codon"), "bench/codon/sum.py"),
        }
    )
    if args.only and set(args.only) - {c["id"] for c in cases}:
        parser.error("unknown application")
    os.environ.update(
        OMP_NUM_THREADS=str(args.omp_threads),
        MKL_NUM_THREADS="1",
        PYTHONHASHSEED="0",
        OPENBLAS_NUM_THREADS="1",
        CODON_PYTHON="/nonexistent/imre-native-codon-libpython.so",
    )
    report = {
        "imre_revision": revision(ROOT),
        "dirty": bool(
            subprocess.check_output(["git", "-C", ROOT, "status", "--porcelain"])
        ),
        "codon_revision": revision(checkout),
        "sha256": {
            str(p): digest(p)
            for p in (
                compiler,
                runtime,
                codon,
                Path(__file__),
                checkout / "bench/refresh.py",
                *(codon.parent.parent / "lib/codon").glob("libcodon*.so"),
            )
        },
        "affinity": sorted(os.sched_getaffinity(0)),
        "omp_threads": args.omp_threads,
        "host": platform.platform(),
        "python": sys.version,
        "samples": args.samples,
        "build_only": args.build_only,
        "quick": args.quick,
        "taq_as_words": args.taq_as_words,
        "complete": False,
        "selected": [c["id"] for c in cases if not args.only or c["id"] in args.only],
        "imre_link_flags": link_flags,
        "cases": {},
    }
    if args.lto_linker:
        report["sha256"][str(args.lto_linker)] = digest(args.lto_linker)
    if args.codon_builds:
        report["codon_builds"] = codon_identity(codon, report["sha256"], CODON_FLAGS)
    if args.numpy_site:
        report["npbench_import"] = npbench_import(
            compiler, args.numpy_site, directory, catalogue
        )
    # Follow the upstream preparation boundary. Finish compilation, input
    # staging and any uncached CPython runs before starting the first timer.
    pending = []
    for case in cases:
        name = case["id"]
        if args.only and name not in args.only:
            continue
        row = report["cases"][name] = {}
        folder = directory / name
        folder.mkdir()
        source = checkout / case["implementations"]["python"]
        native = checkout / case["implementations"]["codon"]
        if name != "sum":
            # Use the CPU workers selected by the upstream runner, including
            # its validation checksum for Go and high-resolution timers.
            for backend in ("python", "codon"):
                code, origin, edits = suite["application_source"](
                    name, backend, args.quick
                )
                original = checkout / origin
                path = folder / (backend + original.suffix)
                path.write_text(code)
                row[backend + "_source"] = {
                    "original": origin,
                    "sha256": digest(original),
                    "adaptations": edits,
                }
                if backend == "python":
                    source = path
                else:
                    native = path
            if native.read_bytes() == source.read_bytes():
                native = source
        row["sources"] = {str(p): digest(p) for p in (source, native)}
        row["imre"] = build(
            [
                compiler,
                "build",
                source,
                "--opt-level",
                "3",
                "--no-cache",
                "--clang",
                args.clang,
                "--runtime",
                runtime,
                *link_flags,
                "-o",
                folder / "imre",
            ],
            folder,
            "imre",
        )
        # Probe both compilers even when only one can run the workload.
        commands = {"python": source}
        if not row["imre"]["returncode"]:
            commands["imre"] = folder / "imre"
        for engine, path in [("codon", native)] + (
            [("codon_serial", source)] if source != native else []
        ):
            row[engine] = build_reference(
                codon,
                path,
                folder,
                engine,
                args.codon_builds,
                report.get("codon_builds"),
            )
            if not row[engine]["returncode"]:
                commands[engine] = folder / engine
        row["binaries"] = {k: digest(p) for k, p in commands.items() if k != "python"}
        if row["imre"]["returncode"]:
            row["status"] = "imre-build-failed"
        else:
            argv = case["arguments"]
            if args.quick:
                argv = {
                    "primes": ["1000"],
                    "fannkuch": ["7"],
                    "binary_trees": ["10"],
                    "nbody": ["10000"],
                    "set_partition": ["10"],
                }.get(name, argv)
            if not args.build_only and name in ("taq", "word_count"):
                text = name == "word_count" and not args.taq_as_words
                data = args.word_source if text else args.taq_source
                if data:
                    data = prepare_input(
                        data.resolve(strict=True),
                        folder,
                        text,
                        args.quick,
                    )
                    row["input_sha256"] = digest(data)
                    row["input_bytes"] = data.stat().st_size
                    argv = [str(data)]
                else:
                    row["status"] = "missing-input"
            row["arguments"] = argv
            if "codon" not in commands:
                row["status"] = "codon-build-failed"
            elif args.build_only:
                row["status"] = "built"
            if "status" not in row:
                try:
                    row["reused_reference"] = bool(
                        args.oracles and (args.oracles / f"{name}.json").exists()
                    )
                    expected = reference(
                        commands["python"],
                        argv,
                        folder,
                        args.oracles,
                        row.get("input_sha256"),
                    )
                    pending.append((name, folder, commands, argv, expected))
                    row["status"] = "prepared"
                except (ValueError, subprocess.CalledProcessError) as error:
                    row.update(status="validation-failed", error=str(error))
        print(name, row["status"], flush=True)
        (directory / "results.json").write_text(json.dumps(report, indent=2) + "\n")
    for name, folder, commands, argv, expected in pending:
        row = report["cases"][name]
        try:
            row.update(
                time_case(
                    commands,
                    argv,
                    folder,
                    args.samples,
                    suite["compare_application"],
                    expected,
                    resource_samples=args.resource_samples,
                )
            )
            row["status"] = "validated"
        except (ValueError, subprocess.CalledProcessError) as error:
            row.update(status="validation-failed", error=str(error))
        print(name, row["status"], row.get("median", ""), flush=True)
        (directory / "results.json").write_text(json.dumps(report, indent=2) + "\n")
    report["complete"] = True
    (directory / "results.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
