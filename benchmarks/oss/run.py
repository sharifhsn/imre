"""Check and benchmark pinned, unchanged Python programs on Linux."""

import argparse
import hashlib
import html
import json
import math
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib
from collections import Counter
from dataclasses import replace
from pathlib import Path
from statistics import geometric_mean, median

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import survey
import workloads
from benchmark import executable, pin_cpu, sha256

HERE = Path(__file__).resolve().parent
LATENCY = {"binaryen", "cmake", "systemd", "verkko"}
HIT = (b"imre cache hit",)
MISS = (b"imre cache miss", b"imre cache store")


class Cache:
    def __init__(self, path, offline):
        self.path = path
        self.offline = offline
        path.mkdir(exist_ok=True, parents=True)

    def fetch(self, url, digest):
        if not re.fullmatch("[0-9a-f]{64}", digest):
            raise ValueError(f"Invalid SHA-256 for {url}")
        dst = self.path / digest
        if not dst.exists():
            if self.offline:
                raise FileNotFoundError(f"Missing cached file {digest} for {url}")
            with tempfile.TemporaryDirectory(dir=self.path) as tmp:
                path = Path(tmp) / "download"
                subprocess.run(
                    [
                        "curl",
                        "-qfsSL",
                        "--proto",
                        "=https",
                        "--retry",
                        "3",
                        "--max-time",
                        "90",
                        "-o",
                        path,
                        url,
                    ],
                    check=True,
                )
                if sha256(path) != digest:
                    raise ValueError(f"Download checksum mismatch for {url}")
                path.replace(dst)
        elif sha256(dst) != digest:
            raise ValueError(f"Corrupt cache entry {dst} for {url}")
        return dst

    def raw(self, source, digest):
        if (
            not re.fullmatch(r"[\w.-]+/[\w.-]+/[0-9a-f]{40}/[\w./+-]+", source)
            or ".." in Path(source).parts
        ):
            raise ValueError(f"Invalid GitHub pin {source}")
        return self.fetch(f"https://raw.githubusercontent.com/{source}", digest)


def environment(work):
    return {"PATH": os.defpath, "HOME": str(work), "LC_ALL": "C.UTF-8"}


def check_status(proc, trace=(), status=0, stderr=""):
    actual = proc.stderr
    if trace == MISS:
        actual = b"".join(
            line
            for line in actual.splitlines(keepends=True)
            if not line.startswith((b"imre object miss ", b"imre object hit "))
        )
    expected = b"".join(line + b"\n" for line in trace) + stderr.encode()
    if proc.returncode != status or actual != expected:
        raise RuntimeError(
            f"{proc.args} exited {proc.returncode} (expected {status}), "
            f"stderr {proc.stderr!r} (expected {expected!r})"
        )


def invoke(job, command, work, *, env=None, trace=()):
    env = (env or environment(work)) | job.env
    if job.creates_directory and job.creates_directory.exists():
        shutil.rmtree(job.creates_directory)
    for name in job.outputs:
        (work / name).unlink(missing_ok=True)
    for name, data in job.in_place.items():
        (work / name).write_bytes(data)
    with (
        (job.stdin or Path(os.devnull)).open("rb") as inp,
        (work / "stdout").open("wb") as out,
    ):
        start = time.perf_counter_ns()
        for args in job.calls:
            proc = subprocess.run(
                [*command, *args],
                check=False,
                cwd=job.cwd or work,
                env=env,
                stdin=inp,
                stdout=out,
                stderr=subprocess.PIPE,
                timeout=60,
            )
            check_status(proc, trace, job.status, job.stderr)
        elapsed = time.perf_counter_ns() - start
    for name, expected in job.outputs.items():
        if expected is None:
            if os.path.lexists(work / name):
                raise ValueError(f"{job.name} ({command[0]}) did not remove {name}")
            continue
        if name == job.absolute_path_output:
            # These tools print their own source or target path. Keep the
            # repository-relative suffix and verify the exact temporary prefix.
            data = (work / name).read_bytes()
            prefix = os.fsencode(work) + b"/"
            if data.count(prefix) != 1:
                raise ValueError(f"{job.name} missing unique absolute path in {name}")
            actual = hashlib.sha256(data.replace(prefix, b"./")).hexdigest()
        else:
            actual = sha256(work / name)
        if actual != expected:
            raise ValueError(
                f"{job.name} ({command[0]}) {name}: {actual} != {expected}"
            )
    return elapsed


def measure_latency(args, job, work, source, flags):
    """Time independent cold builds and runs, then a cache hit and an edit."""
    original = source.read_bytes()
    samples = {"cold_build": [], "cold_run": [], "cached_run": [], "edit_run": []}
    run = [args.compiler, "run", *flags, source, "--"]
    for _ in range(args.samples):
        with tempfile.TemporaryDirectory() as tmp:
            env = dict(
                environment(work), IMRE_CACHE_DIR=tmp + "/build", IMRE_CACHE_TRACE="1"
            )
            binary = work / "cold"
            start = time.perf_counter_ns()
            proc = subprocess.run(
                [args.compiler, "build", *flags, source, "-o", binary],
                check=False,
                cwd=work,
                env=env,
                capture_output=True,
                timeout=120,
            )
            samples["cold_build"].append(time.perf_counter_ns() - start)
            check_status(proc, MISS)
            invoke(job, [binary], work)
            fresh = dict(env, IMRE_CACHE_DIR=tmp + "/run")
            samples["cold_run"].append(invoke(job, run, work, env=fresh, trace=MISS))
            samples["cached_run"].append(invoke(job, run, work, env=env, trace=HIT))

            # Require new behavior, so stale executable or object reuse fails.
            marker = b"latency edit"
            digest = hashlib.sha256((work / "stdout").read_bytes() + marker + b"\n")
            edited = replace(job, outputs=job.outputs | {"stdout": digest.hexdigest()})
            try:
                source.write_bytes(original + b"\nprint('" + marker + b"')\n")
                samples["edit_run"].append(
                    invoke(edited, run, work, env=env, trace=MISS)
                )
            finally:
                source.write_bytes(original)
    return samples


def measure(args, spec, work, cache):
    pin = cache.raw(spec["source"], spec["sha256"])
    relative = Path(spec["source"].split("/", 3)[3])
    source = work / (relative if spec.get("in_tree") else relative.name)
    source.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(pin, source)
    binary = source.with_name("native")
    flags = ["--quiet", "--opt-level", "3", "--runtime", args.runtime]
    if args.clang:
        flags.extend(["--clang", args.clang])
    start = time.perf_counter_ns()
    subprocess.run(
        [args.compiler, "build", "--no-cache", *flags, source, "-o", binary],
        cwd=work,
        env=environment(work),
        check=True,
        stdout=subprocess.PIPE,
        timeout=120,
    )
    compile_ns = time.perf_counter_ns() - start
    commands = {"cpython": [sys.executable, "-I", source], "imre": [binary]}
    if spec["name"] in {"libadwaita-palette", "grpc-tracers"}:
        # Upstream uses non-raw strings with regex escapes.
        commands["cpython"].insert(2, "-Wignore::SyntaxWarning")
    rustc = None
    for job in workloads.prepare(spec, work, cache):
        metadata = {}
        if job.rust_inputs:
            if rustc is None:
                reference = HERE / (spec["name"] + ".rs")
                rust = work / "reference"
                subprocess.run(
                    ["rustc", "--edition=2024", "-O", reference, "-o", rust],
                    check=True,
                    timeout=120,
                )
                commands["rust"] = [rust]
                rustc = subprocess.check_output(
                    ["rustc", "--version"], text=True
                ).strip()
            metadata["rustc"] = rustc
            metadata["input_bytes"] = sum(p.stat().st_size for p in job.rust_inputs)
            if len(job.rust_inputs) == 1:
                metadata["input_sha256"] = sha256(job.rust_inputs[0])
            else:
                metadata["input_sha256_by_file"] = {
                    p.name: sha256(p) for p in job.rust_inputs
                }
            metadata["speedup_goal"] = 1 if job.name in ("graphaligner", "odgi") else 3
            if spec["name"] == "verkko" or (
                spec["name"] == "odgi" and job.name != "odgi"
            ):
                metadata["rust_time_goal"] = 1.5
        elif job.name in (
            "espnet",
            "vg",
            "sra-tools-32x",
            "kaldi-filt",
            "kaldi-scores",
            "glib-gunibreak",
        ):
            metadata["speedup_goal"] = 3
        wall = {key: [] for key in commands}
        order = list(commands)
        for sample in range(-1, args.samples):
            # Rotate each reversed/forward pair to cover all six orders.
            if len(order) == 3 and sample > 0 and sample % 2 == 0:
                order = order[1:] + order[:1]
            for key in order if sample % 2 else reversed(order):
                ns = invoke(job, commands[key], work)
                if sample >= 0:
                    wall[key].append(ns)
        if job.name in LATENCY and not args.clang:
            metadata["latency_ns"] = measure_latency(args, job, work, source, flags)
        yield dict(
            name=job.name,
            source=spec["source"],
            sha256=spec["sha256"],
            calls=len(job.calls),
            outputs=job.outputs,
            exit_status=job.status,
            stderr=job.stderr,
            compile_ns=compile_ns,
            executable_bytes=binary.stat().st_size,
            wall_ns=wall,
            **metadata,
        )
        if args.latency_only:
            break


def link(source, label):
    owner, project, ref, path = source.split("/", 3)
    return f"[{label}](https://github.com/{owner}/{project}/blob/{ref}/{path})"


def report(result):
    print("## Upstream Python scripts")
    scripts = {job["source"] for job in result["jobs"]}
    if scripts:
        print(
            f"\nVerified outputs for {len(scripts)} unchanged scripts "
            f"across {len(result['jobs'])} timed jobs."
        )
        print(
            "\nWall medians include process startup and I/O. Header generators run serially. "
            "Payback counts jobs needed to cover one uncached build.\n"
        )
        print(
            "| Job | Calls | CPython ms | Imre ms | CPython / Imre | Compile ms | Payback |"
        )
        print("|---|---:|---:|---:|---:|---:|---:|")
        for job in result["jobs"]:
            cp = median(job["wall_ns"]["cpython"])
            native = median(job["wall_ns"]["imre"])
            cost = job["compile_ns"]
            payback = math.ceil(cost / (cp - native)) if cp > native else "—"
            speed = f"{cp / native:.2f}×"
            if native > cp:
                speed = f"**{speed} (slower than CPython)**"
            elif cp / native < job.get("speedup_goal", 1):
                speed = f"**{speed} (below {job['speedup_goal']}× goal)**"
            print(
                f"| {link(job['source'], job['name'])} | {job['calls']} | "
                f"{cp / 1e6:.2f} | {native / 1e6:.2f} | {speed} | {cost / 1e6:.0f} | {payback} |"
            )
    cli = [job for job in result["jobs"] if "latency_ns" in job]
    if cli:
        print("\n### Native CLI latency\n")
        print(
            "Wall medians in ms. The edit adds one line of output to a temporary copy.\n"
        )
        print(
            "| Job | CPython | Empty cache build | Empty cache run | Cached run | Edit + run | Binary MiB |"
        )
        print("|---|---:|---:|---:|---:|---:|---:|")
        for job in cli:
            cp = median(job["wall_ns"]["cpython"]) / 1e6
            build, cold, hot, edit = (
                median(job["latency_ns"][key]) / 1e6
                for key in ("cold_build", "cold_run", "cached_run", "edit_run")
            )
            cached = f"{hot:.2f}" if hot < cp else f"**{hot:.2f} (no speedup)**"
            print(
                f"| {job['name']} | {cp:.2f} | {build:.2f} | {cold:.2f} | {cached} | {edit:.2f} | "
                f"{job['executable_bytes'] / 2**20:.2f} |"
            )
    elif any(job["name"] in LATENCY for job in result["jobs"]):
        print("\nCLI latency skipped because the Clang override disables caching.")
    references = [job for job in result["jobs"] if "rust" in job["wall_ns"]]
    if references:
        print("\n### Genome graph and alignment throughput\n")
        print(
            "Throughput uses total input MB per wall second. Lower Imre / Rust time is better.\n"
        )
        if any(job["name"] == "verkko" for job in references):
            print(
                "Verkko reads four generated files per job, with 40,000 or 120,000 alignments.\n"
            )
        print("| Job | CPython MB/s | Imre MB/s | Rust MB/s | Rust ms | Imre / Rust |")
        print("|---|---:|---:|---:|---:|---:|")
        for job in references:
            cp, native, rust = (
                median(job["wall_ns"][k]) for k in ("cpython", "imre", "rust")
            )
            size = job["input_bytes"] * 1000
            ratio = f"{native / rust:.2f}×"
            if "rust_time_goal" in job and native / rust > job["rust_time_goal"]:
                ratio = f"**{ratio} (above {job['rust_time_goal']}× goal)**"
            print(
                f"| {job['name']} | {size / cp:.1f} | {size / native:.1f} | "
                f"{size / rust:.1f} | {rust / 1e6:.2f} | {ratio} |"
            )
    rows = result["survey"]
    if not rows:
        return
    sample = result["sample"]
    verified = sum(r["source"] in scripts for r in sample)
    passed = sum(r["default"] is None for r in sample)
    reachable = sum(r["reachable"] is None for r in sample)
    projects = {tuple(r["source"].split("/", 2)[:2]) for r in sample}
    print("\n### Independent script sample\n")
    print(
        f"{passed}/{len(sample)} scripts pass the default check, "
        f"{reachable}/{len(sample)} with reachable-only checking. "
        f"This sample covers {len(projects)} projects. "
        f"This run executed and verified {verified} of the sampled scripts."
    )
    blockers = Counter(
        survey.first_blocker(r["default"]) for r in sample if r["default"]
    )
    if blockers:
        print("\nMost frequent first diagnostics in default mode\n")
        for reason, count in blockers.most_common(5):
            print(f"- {count} × {html.escape(reason)}")
    diagnostics(sample)

    print("\n### Previously blocked scripts\n")
    counts = Counter(r["blocker"] for r in rows)
    accepted = sum(r["default"] is None or r["reachable"] is None for r in rows)
    print(
        f"\n{accepted} of {len(rows)} previously blocked scripts pass at least one check. "
        "The survey checks without execution. Full runs also time promoted scripts.\n"
    )
    print("First blockers on the Milestone 7 baseline\n")
    print(", ".join(f"{key} ({n})" for key, n in counts.most_common()))
    diagnostics(rows)

    challenge = result["challenge"]
    both = sum(r["default"] is None and r["reachable"] is None for r in challenge)
    verified = sum(r["source"] in scripts for r in challenge)
    print("\n### Milestone 17 challenge\n")
    print(
        f"{both}/{len(challenge)} pass both checks. This run verified {verified} unchanged scripts."
    )
    sources = {row["source"] for row in challenge}
    timings = [
        median(job["wall_ns"]["cpython"]) / median(job["wall_ns"]["imre"])
        for job in result["jobs"]
        if job["source"] in sources
    ]
    if timings:
        print(
            f"Geometric mean speedup over CPython across {len(timings)} jobs, excluding builds, is {geometric_mean(timings):.2f}×."
        )
    diagnostics(challenge)


def diagnostics(rows):
    print("\n<details><summary>Current compiler diagnostics</summary>\n")
    print("| Script | Default check | Reachable only |")
    print("|---|---|---|")
    for row in rows:
        source = row["source"]
        title = f"{source.split('/')[1]}/{Path(source).name}"
        if row["default"] and row["default"][0].isdigit():
            source += "#L" + row["default"].split(":", 1)[0]
        first, second = (
            html.escape(row[k]).replace("|", "&#124;") if row[k] else "**Passed**"
            for k in ("default", "reachable")
        )
        print(
            f"| {link(source, title)} | {first} | {second if second != first else 'Same'} |"
        )
    print("\n</details>")


def main():
    specs = tomllib.loads((HERE / "workloads.toml").read_text())["script"]
    scripts = tomllib.loads((HERE / "survey.toml").read_text())["script"]
    sample = survey.sample()
    challenge = tomllib.loads((HERE / "challenge.toml").read_text())["script"]
    old = {row.get("sha256") for row in scripts + sample + specs}
    hashes = {row["sha256"] for row in challenge}
    if len(challenge) != 32 or len(hashes) != 32 or hashes & old:
        raise ValueError("Expected 32 new, distinct challenge scripts")
    promoted = {
        row["workload"]: row
        for row in scripts + sample + challenge
        if "workload" in row
    }
    for spec in specs:
        if "source" not in spec:
            pin = promoted.pop(spec["name"])
            spec.update(source=pin["source"], sha256=pin["sha256"])
    if promoted:
        raise ValueError(f"Missing workload specifications for {sorted(promoted)}")
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--compiler", default="target/release/imre")
    p.add_argument(
        "--runtime", type=Path, default=Path("target/release/libimre_runtime.a")
    )
    p.add_argument("--clang", help="Override the native toolchain and skip CLI latency")
    p.add_argument("--cpu", type=int)
    p.add_argument("--samples", type=int, default=6)
    subset = p.add_mutually_exclusive_group()
    subset.add_argument(
        "--workload", choices=[s["name"] for s in specs], help="Only run this script"
    )
    subset.add_argument(
        "--survey-only",
        action="store_true",
        help="Check all three script collections without execution",
    )
    subset.add_argument(
        "--latency-only",
        action="store_true",
        help="Only run jobs with native CLI latency measurements",
    )
    p.add_argument("--cache", type=Path, default=HERE.parent / "local/oss")
    p.add_argument(
        "--offline", action="store_true", help="Require all pinned assets in the cache"
    )
    p.add_argument(
        "--output", type=Path, required=True, help="New file for raw JSON measurements"
    )
    args = p.parse_args()
    if args.output.exists() or args.samples < 2 or args.samples % 2:
        p.error("use a new output path and a positive even sample count")
    if sys.implementation.name != "cpython":
        p.error("use the reference CPython interpreter")
    if args.clang and args.latency_only:
        p.error("--clang disables caching and cannot measure CLI latency")
    os.environ.pop("IMREFLAGS", None)
    os.environ.pop("IMRE_ENCODED_FLAGS", None)
    args.compiler = executable(args.compiler)
    cache = Cache(args.cache, args.offline)
    result = {
        "revision": subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=HERE, text=True
        ).strip(),
        "cpu": pin_cpu(args.cpu),
        "platform": platform.platform(),
        "python": sys.version,
        "compiler_sha256": sha256(Path(args.compiler)),
        "jobs": [],
        "sample": [],
        "survey": [],
        "challenge": [],
        "harness_sha256": {
            f.name: sha256(f)
            for f in HERE.iterdir()
            if f.suffix in (".toml", ".py", ".rs")
        },
    }
    if not args.workload and not args.latency_only:
        with tempfile.TemporaryDirectory() as tmp:
            result["survey"] = survey.run(scripts, args.compiler, Path(tmp), cache.raw)
            result["sample"] = survey.run(sample, args.compiler, Path(tmp), cache.raw)
            result["challenge"] = survey.run(
                challenge, args.compiler, Path(tmp), cache.raw
            )
    if not args.survey_only:
        args.runtime = args.runtime.resolve()
        if args.clang:
            args.clang = executable(args.clang)
        bundled = Path(args.compiler).parent / "imre-toolchain/bin/clang"
        clang = args.clang or (bundled if bundled.is_file() else "/usr/bin/clang-18")
        result["clang"] = subprocess.check_output(
            [clang, "--version"], text=True
        ).splitlines()[0]
        result["clang_override"] = args.clang
        result["runtime_sha256"] = sha256(args.runtime)
        for spec in specs:
            if args.workload and args.workload != spec["name"]:
                continue
            if args.latency_only and spec["name"] not in LATENCY:
                continue
            with tempfile.TemporaryDirectory() as tmp:
                result["jobs"].extend(measure(args, spec, Path(tmp), cache))
    with args.output.open("x") as out:
        json.dump(result, out, indent=2)
    report(result)


if __name__ == "__main__":
    main()
