"""Benchmark Python applications and streaming reductions against CPython and Rust on Linux."""

import argparse
import ensurepip
import gzip
import hashlib
import json
import os
import re
import runpy
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from itertools import combinations, permutations
from pathlib import Path
from statistics import median

import tomllib

HERE = Path(__file__).resolve().parent
BENCH = HERE.parent
ROOT = BENCH.parent
EXAMPLES = ROOT / "examples"
RUFF_STUDY = BENCH / "results/2026-10-22-collector-ownership-study.tar.xz"
sys.path.insert(0, str(BENCH))
import conformance_grouping_inputs as captures
from benchmark import pin_cpu, sha256

ENV = dict(os.environ, PYTHONHASHSEED="0", CONFORMANCE_SUITE_COMMIT=captures.REVISION)
ENV.pop("PYTHONDONTWRITEBYTECODE", None)
CATALOG_SHA = "753cd906307c1b4f830e9348703e0110ba38fddd97293780f146f78f0ed9a3f6"
PIP_SHA = "99cb1c2899893b075ff56e4ed0af55669a955b49ad7fb8d8603ecdaf4ed653fb"
REPORT_SHA = "d344028e110af50b714d5c6ce775848386168a91035fbeb2d3742e68b4946780"
UNCHANGED_SHA = "a4a923171a0f8f6d3488bfa738ef997dfe5cea0b613b522e34f7a837a756e169"


def check(actual, expected, context):
    if actual != expected:
        raise ValueError(f"{context}: expected {expected}, got {actual}")


def checked_run(cmd, work, expected, output=None):
    if output:
        output.unlink(missing_ok=True)
    result = subprocess.run(
        cmd, check=False, cwd=work, env=ENV, capture_output=True, timeout=120
    )
    if result.returncode or result.stderr:
        raise RuntimeError(f"{cmd}: exit {result.returncode}, stderr {result.stderr!r}")
    if output:
        check(result.stdout, b"", cmd)
        check(sha256(output), expected, cmd)
    else:
        check(hashlib.sha256(result.stdout).hexdigest(), expected, cmd)


def build_native(a, source, module_root, imre):
    start = time.perf_counter_ns()
    subprocess.run(
        [
            a.compiler.resolve(),
            "build",
            source,
            "--module-root",
            module_root,
            "--reachable-only",
            "--runtime",
            a.runtime,
            "--clang",
            a.clang,
            "--no-cache",
            "--opt-level",
            "3",
            "-o",
            imre,
        ],
        check=True,
    )
    return time.perf_counter_ns() - start


def build(a, work, source, crate, name):
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    subprocess.run(
        [
            "cargo",
            "build",
            "--locked",
            "--release",
            "--manifest-path",
            crate / "Cargo.toml",
            "--bin",
            name,
            "--target-dir",
            target,
        ],
        cwd=ROOT,
        check=True,
    )
    rust = target / "release" / name
    imre = work / "native"
    info = {
        "compile_ns": build_native(a, source, source.parent, imre),
        "binary_bytes": {"imre": imre.stat().st_size, "rust": rust.stat().st_size},
        "binary_sha256": {"imre": sha256(imre), "rust": sha256(rust)},
    }
    return {
        "cpython": [sys.executable, "-s", source],
        "imre": [imre],
        "rust": [rust],
    }, info


def ruff_source(work):
    upstream = EXAMPLES / "conformance_report/upstream"
    source = upstream / "conformance.py"
    pin = captures.read(upstream / "UPSTREAM.json")
    check(sha256(source), pin["files"][source.name], source)
    return source, pin["revision"]


def ruff(a, work):
    source, revision = ruff_source(work)
    cmds, info = build(
        a,
        work,
        source,
        BENCH / "reference/conformance_report",
        "conformance-report-reference",
    )
    _, _, files = captures.unpack(RUFF_STUDY, work)
    groups = sorted({p.name.split("_")[0] for p in files.iterdir()})
    files.rename(work / "tests")
    (work / "src").mkdir()
    (work / "src/test_groups.toml").write_text(
        "".join(f'[{g}]\nname="{g}"\nhref=""\n' for g in groups)
    )
    for side in ("old", "new"):
        replay = work / side
        replay.write_text(f"#!/bin/sh\nexec cat changed-github/{side}.json\n")
        replay.chmod(0o755)
    for engine, cmd in cmds.items():
        cmd += (
            ["--suite", ".", "--stdout"] if engine == "rust" else ["--tests-path", "."]
        )
        cmd += ["--format", "github", "--old-ty", "./old", "--new-ty"]
        checked_run([*cmd, "./old"], work, UNCHANGED_SHA)
        cmd.append("./new")
    info.update(revision=revision, fixture_sha256=captures.ARCHIVE_SHA256)
    return cmds, REPORT_SHA, None, info


def installer_source(work):
    runpy.run_path(str(ROOT / "tests/wheel_record.py"))["verify_vendor"]()
    example = EXAMPLES / "wheel_record"
    src = shutil.copytree(
        example / "upstream", work / "src", ignore=shutil.ignore_patterns("__pycache__")
    )
    driver = Path(shutil.copy2(example / "validate.py", src))
    return driver, captures.read(example / "UPSTREAM.json")["commit"]


def installer(a, work):
    driver, revision = installer_source(work)
    wheel = a.wheel.resolve()
    check(sha256(wheel), PIP_SHA, wheel)
    cmds, info = build(a, work, driver, HERE, "verify-wheel")
    bad = work / "bad" / wheel.name
    member = runpy.run_path(str(ROOT / "tests/wheel_record.py"))["tamper_real"](
        wheel, bad
    )
    for engine, cmd in cmds.items():
        proc = subprocess.run(
            [*cmd, bad],
            check=False,
            cwd=work,
            env=ENV,
            capture_output=True,
            timeout=120,
        )
        if proc.returncode <= 0 or member.encode() not in proc.stderr:
            raise ValueError(f"{engine} failed corrupt member check: {proc.stderr!r}")
        cmd.append(wheel)
    info.update(revision=revision, fixture_sha256=PIP_SHA)
    return cmds, hashlib.sha256(b"").hexdigest(), None, info


def uv_source(work):
    example = EXAMPLES / "python_catalog"
    source = example / "upstream/fetch-download-metadata.py"
    pin = captures.read(source.parent / "UPSTREAM.json")
    check(sha256(source), pin["files"][source.name], source)
    shutil.copyfile(source, work / "catalog.py")
    for name in ("main.py", "httpx.py"):
        shutil.copyfile(HERE / "uv" / name, work / name)
    return work / "main.py", pin["revision"]


def uv(a, work):
    example = EXAMPLES / "python_catalog"
    driver, revision = uv_source(work)
    cmds, info = build(
        a,
        work,
        driver,
        BENCH / "reference/python_catalog",
        "python-catalog-reference",
    )
    sample = example / "sample"
    archive = sample / "python-build-standalone.ndjson.gz"
    provenance = captures.read(sample / "provenance.json")
    check(sha256(archive), provenance["gzip_sha256"], archive)
    release_index = work / "index.ndjson"
    output = work / "download-metadata.json"
    release_index.touch()
    cmds["rust_grouped"] = [*cmds["rust"], "--grouped"]
    port = work / "streaming"
    info["port_compile_ns"] = build_native(a, example / "__main__.py", EXAMPLES, port)
    info["binary_sha256"]["imre_port"] = sha256(port)
    info["binary_bytes"]["imre_port"] = port.stat().st_size
    cmds["imre_port"] = [port]
    for engine, cmd in cmds.items():
        cmd.append(release_index)
        if engine in ("rust", "rust_grouped", "imre_port"):
            cmd.append(output)
        checked_run(cmd, work, hashlib.sha256(b"{}\n").hexdigest(), output)
    with gzip.open(archive) as src, release_index.open("wb") as dst:
        shutil.copyfileobj(src, dst)
    check(sha256(release_index), provenance["sha256"], release_index)
    info.update(revision=revision, fixture_sha256=provenance["sha256"])
    return cmds, CATALOG_SHA, output, info


def application_probes(a, base):
    """Try the same sources used by the original three application jobs."""
    report = {}
    for name, stage in (
        ("ruff", ruff_source),
        ("installer", installer_source),
        ("uv", uv_source),
    ):
        work = base / name
        work.mkdir()
        source, revision = stage(work)
        native = work / "native"
        build_native(a, source, source.parent, native)
        flags = ["-release", "-numerics=py"]
        codon = work / "codon"
        result = subprocess.run(
            [a.codon_streams, "build", *flags, source, "-o", codon],
            env=dict(ENV, CODON_PATH=str(source.parent)),
            cwd=work,
            capture_output=True,
            check=False,
        )
        text = re.sub(r"\x1b\[[0-9;]*m", "", result.stderr.decode(errors="replace"))
        report[name] = {
            "revision": revision,
            "source_files": {
                str(path.relative_to(source.parent)): sha256(path)
                for path in sorted(source.parent.rglob("*.py"))
            },
            "imre_sha256": sha256(native),
            "codon_flags": flags,
            "codon_returncode": result.returncode,
            "codon_diagnostic": text.replace(str(source.parent), "<src>").splitlines()[
                :3
            ],
        }
        if result.returncode == 0:
            report[name]["codon_sha256"] = sha256(codon)
    return report


def count_sha(n):
    return hashlib.sha256(f"{n}\n".encode()).hexdigest()


def codon_stream(compiler, source, work):
    """Stage only the type adapters needed by the two pinned stream inputs."""
    text = source.read_text()
    if source.stem == "diagnostics":
        # The fixture uses strings for severity. Codon requires the string
        # projection when comparing a JSON value with a string literal.
        text = text.replace('row["severity"]', 'row["severity"].as_str()')
    elif source.stem == "fastq":
        text = (
            text.replace("from collections.abc import Iterator\n", "")
            .replace("from typing import TextIO\n", "")
            .replace("rows: TextIO", "rows")
            .replace(" -> Iterator[str]", "")
        )
    else:
        raise ValueError(f"unknown stream {source.name}")
    staged = work / source.name
    staged.write_text(text)
    binary = work / "codon"
    flags = ["-release", "-numerics=py"]
    subprocess.run([compiler, "build", *flags, staged, "-o", binary], check=True)
    return [binary], {
        "flags": flags,
        "source": text,
        "compiler_sha256": sha256(compiler),
        "binary_sha256": sha256(binary),
        "binary_bytes": binary.stat().st_size,
    }


def stream(a, work, chunk, count, damaged, exception):
    source = HERE / f"{work.name}.py"
    cmds, info = build(a, work, source, HERE, work.name)
    if a.codon_streams:
        cmds["codon"], info["codon"] = codon_stream(a.codon_streams, source, work)
    empty, bad = work / "empty", work / "bad"
    empty.touch()
    bad.write_bytes(damaged)
    for engine, cmd in cmds.items():
        checked_run([*cmd, empty], work, count_sha(0))
        proc = subprocess.run(
            [*cmd, bad],
            check=False,
            cwd=work,
            env=ENV,
            capture_output=True,
            timeout=120,
        )
        error = b"Error:" if engine == "rust" else exception
        if engine == "codon":
            # An uncaught Codon exception aborts the process after reporting
            # the error class. Retain this difference from the Python CLI.
            info["codon"]["damaged_exit"] = proc.returncode
            if (
                proc.returncode == -signal.SIGABRT
                and not proc.stdout
                and exception in proc.stderr
            ):
                continue
        if proc.returncode <= 0 or proc.stdout or error not in proc.stderr:
            raise ValueError(f"{work.name} failed {engine} error check: {proc!r}")
    (work / "small").write_bytes(chunk)
    large = work / "large"
    with large.open("wb") as output:
        for _ in range(8):
            output.write(chunk)
    info.update(
        source_sha256=sha256(source),
        fixture_sha256=sha256(large),
        input_bytes=large.stat().st_size,
        small_output_sha256=count_sha(count),
    )
    return cmds, count_sha(8 * count), None, info


def diagnostics(a, work):
    # With --codon-streams the three unchanged applications are compile
    # probes only. No Ruff execution has staged the diagnostic captures.
    if a.codon_streams:
        changed, _, _ = captures.unpack(RUFF_STUDY, work / "captures")
    else:
        changed = work.parent / "ruff/changed-github"
    rows = captures.read(changed / "new.json")
    chunk = "".join(
        json.dumps(row, ensure_ascii=False, separators=(",", ":")) + "\n"
        for row in rows
    ).encode()
    damaged = b'{"severity":"major"}\n{"severity":"minor","unused":[1,]}\n'
    return stream(a, work, chunk * 20, 23_600, damaged, b"JSONDecodeError")


def fastq(a, work):
    specs = tomllib.loads((BENCH / "oss/workloads.toml").read_text())["script"]
    pin = next(spec for spec in specs if spec["name"] == "vg")["input"][0]
    path = a.fastq
    if path is None:
        from oss.run import Cache

        path = Cache(BENCH / "local/oss", offline=False).raw(
            pin["source"], pin["sha256"]
        )
    else:
        check(sha256(path), pin["sha256"], path)
    damaged = b"@one\nGC\n+\n!!\n@two\nGC\n+\n\xff!\n"
    return stream(a, work, path.read_bytes(), 1_359_440, damaged, b"UnicodeDecodeError")


def time_programs(cmds, expected, output, work, launcher, samples, small=None):
    times = {engine: [] for engine in cmds}
    peaks = {}
    metrics = work / "metrics"
    orders = list(permutations(cmds))
    if len(cmds) == 4:
        # Run the 12 even permutations first. Each engine appears three times
        # in each position, and the original three still visit all six orders twice.
        orders.sort(key=lambda order: sum(a > b for a, b in combinations(order, 2)) % 2)

    def sample(cmd, digest):
        checked_run([launcher, metrics, *cmd], work, digest, output)
        ns, kib = map(int, metrics.read_text().split())
        if ns <= 0 or kib <= 0:
            raise ValueError(f"invalid process metrics for {cmd}")
        return ns, kib

    if small:
        small_peaks = {
            engine: sample([*cmd, work / "small"], small)[1]
            for engine, cmd in cmds.items()
        }
        cmds = {engine: [*cmd, work / "large"] for engine, cmd in cmds.items()}
    # Use the discarded warmup for RSS. wait4 observes only the fresh child.
    for n in range(-1, samples):
        for engine in orders[max(0, n) % len(orders)]:
            ns, kib = sample(cmds[engine], expected)
            if n < 0:
                peaks[engine] = kib
            else:
                times[engine].append(ns)
    wall = {engine: median(values) for engine, values in times.items()}
    result = {"samples_ns": times, "median_ns": wall, "peak_rss_kib": peaks}
    if small:
        result["small_peak_rss_kib"] = small_peaks
    return result


def measure(cmds, expected, output, work, launcher, samples, small=None):
    cmds = dict(cmds)
    port = cmds.pop("imre_port", None)
    result = time_programs(cmds, expected, output, work, launcher, samples, small)
    wall = result["median_ns"]
    speedup = wall["cpython"] / wall["imre"]
    ratio = wall["imre"] / wall["rust"]
    result.update(
        output_sha256=expected,
        cpython_speedup=speedup,
        rust_ratio=ratio,
        goal_met=speedup >= (10 if small else 5) and ratio <= 1.5,
    )
    if small:
        peaks = result["peak_rss_kib"]
        small_peaks = result["small_peak_rss_kib"]
        growth = peaks["imre"] - small_peaks["imre"]
        result["imre_rss_growth_kib"] = growth
        result["goal_met"] &= peaks["imre"] <= peaks["rust"] + 8192 and growth <= 2048
    if "rust_grouped" in wall:
        result["rust_grouped_ratio"] = wall["imre"] / wall["rust_grouped"]
    if port:
        # Preserve the upstream sample order and compare both streaming programs separately.
        pair = time_programs(
            {"imre": port, "rust": cmds["rust"]},
            expected,
            output,
            work,
            launcher,
            samples,
        )
        pair["rust_ratio"] = pair["median_ns"]["imre"] / pair["median_ns"]["rust"]
        result["streaming_port"] = pair
    return result


def report(rows, streaming=False):
    engines = ("cpython", "imre", "rust")
    goal = 10 if streaming else 5
    print(
        f"| App | CPython ms | Imre ms | Rust ms | CPython / Imre ≥{goal} | Imre / Rust ≤1.5 | Goal |"
    )
    print("|---|---:|---:|---:|---:|---:|---|")
    for name, row in rows.items():
        times = " | ".join(f"{row['median_ns'][k] / 1e6:.2f}" for k in engines)
        status = "met" if row["goal_met"] else "missed"
        print(
            f"| {name} | {times} | {row['cpython_speedup']:.2f} | {row['rust_ratio']:.2f} | {status} |"
        )
    print()
    print(
        "| App | CPython RSS MiB | Imre RSS MiB | Rust RSS MiB | Imre build s | Imre binary MiB | Rust binary MiB |"
    )
    print("|---|---:|---:|---:|---:|---:|---:|")
    for name, row in rows.items():
        rss = " | ".join(f"{row['peak_rss_kib'][k] / 1024:.2f}" for k in engines)
        size = " | ".join(f"{n / 2**20:.2f}" for n in row["binary_bytes"].values())
        print(f"| {name} | {rss} | {row['compile_ns'] / 1e9:.2f} | {size} |")
    if streaming:
        print(
            "\nThe goal also limits Imre peak RSS to Rust + 8 MiB and growth to 2 MiB."
        )
        for name, row in rows.items():
            growth = row["imre_rss_growth_kib"] / 1024
            print(f"- {name} RSS changed by {growth:+.2f} MiB on 8× input.")
        return
    uv = rows["uv"]
    pair = uv["streaming_port"]
    print(
        "\nThe separate grouped uv Rust run took "
        f"{uv['median_ns']['rust_grouped'] / 1e6:.2f} ms with "
        f"{uv['peak_rss_kib']['rust_grouped'] / 1024:.2f} MiB peak RSS. "
        f"Imre took {uv['rust_grouped_ratio']:.2f}× that time. "
        "The goal above uses unchanged uv and streaming Rust."
    )
    print(
        "\nThe typed Python streaming port took "
        f"{pair['median_ns']['imre'] / 1e6:.2f} ms with "
        f"{pair['peak_rss_kib']['imre'] / 1024:.2f} MiB peak RSS, "
        f"{pair['rust_ratio']:.2f}× the paired streaming Rust time. "
        "This separate program is excluded from the uv goal."
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--clang", default="clang-18")
    bundled = Path(ensurepip.__file__).parent / "_bundled/pip-26.1.1-py3-none-any.whl"
    parser.add_argument("--wheel", type=Path, default=bundled)
    parser.add_argument("--samples", type=int, default=12)
    parser.add_argument("--cpu", type=int)
    parser.add_argument(
        "--streams", action="store_true", help="Also measure streaming reductions"
    )
    parser.add_argument("--fastq", type=Path, help="Use a local copy of vg's sim.fq")
    parser.add_argument(
        "--codon-streams",
        type=Path,
        help="Check the three application builds and time both streams with Codon",
    )
    parser.add_argument("--output", type=Path, required=True)
    a = parser.parse_args()
    if (
        sys.implementation.name != "cpython"
        or sys.version_info < (3, 14)
        or sys.flags.optimize
    ):
        parser.error("run with CPython 3.14 or newer without -O")
    if a.samples < 1:
        parser.error("--samples must be positive")
    if a.codon_streams:
        if a.samples % 12:
            parser.error("use a multiple of 12 samples for the four engines")
        a.codon_streams = a.codon_streams.resolve(strict=True)
        ENV["CODON_PYTHON"] = "/nonexistent/imre-native-codon-libpython.so"
    if a.fastq and not (a.streams or a.codon_streams):
        parser.error("--fastq requires --streams")
    rows = {}
    result = {
        "cpython": sys.version,
        "rustc": subprocess.check_output(["rustc", "-V"], text=True).strip(),
        "clang": subprocess.check_output(
            [a.clang, "--version"], text=True
        ).splitlines()[0],
        "compiler_sha256": sha256(a.compiler),
        "runtime_archive": a.runtime.name,
        "runtime_sha256": sha256(a.runtime),
        "applications": rows,
    }
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp)
        if a.codon_streams:
            result["application_probes"] = application_probes(a, base)
        launcher = base / "timer"
        subprocess.run(
            [a.clang, "-O2", BENCH / "catalog_process_usage.c", "-o", launcher],
            check=True,
        )
        cases = {}
        plans = [] if a.codon_streams else [ruff, installer, uv]
        if a.streams or a.codon_streams:
            plans.extend((diagnostics, fastq))
        for prepare in plans:
            work = base / prepare.__name__
            work.mkdir()
            cases[work] = prepare(a, work)
        result["cpu"] = pin_cpu(a.cpu)
        streams = {}
        for work, (cmds, expected, output, info) in cases.items():
            small = info.get("small_output_sha256")
            info.update(
                measure(cmds, expected, output, work, launcher, a.samples, small)
            )
            (streams if small else rows)[work.name] = info
    if streams:
        result["streams"] = streams
    a.output.write_text(json.dumps(result, indent=2) + "\n")
    if rows:
        report(rows)
    if streams:
        print("\n## Streaming reductions\n")
        report(streams, streaming=True)
        if a.codon_streams:
            for name, row in streams.items():
                ns = row["median_ns"]
                print(f"{name} Codon / Imre {ns['codon'] / ns['imre']:.3f}×")


if __name__ == "__main__":
    main()
