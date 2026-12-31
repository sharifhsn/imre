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
import signal
import subprocess
import sys
import tempfile
import time
from collections import Counter
from dataclasses import replace
from pathlib import Path
from statistics import geometric_mean, median, quantiles

import tomllib

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import biopython
import survey
import weblate
import workloads
from benchmark import executable, pin_cpu, sha256

HERE = Path(__file__).resolve().parent
USAGE = HERE.parent / "catalog_process_usage.c"
LATENCY = {"binaryen", "cmake", "systemd", "verkko"}
HIT = (b"imre cache hit",)
MISS = (b"imre cache miss", b"imre cache store")
MAVEN_CENTRAL = "https://repo.maven.apache.org/maven2/"
MAVEN_MIRROR = "https://maven-central.storage-download.googleapis.com/maven2/"


def _download(url, path):
    # A survey fetches many pins from a single host. Give curl time to
    # honor Retry-After on transient 429s.
    subprocess.run(
        [
            "curl",
            "-qfsSL",
            "--compressed",
            "--proto",
            "=https",
            "--retry",
            "7",
            "--retry-max-time",
            "240",
            "--max-time",
            "90",
            "-o",
            path,
            url,
        ],
        check=True,
    )


class Cache:
    def __init__(self, path, offline):
        self.path = path
        self.offline = offline
        self.prefer_mirror = False
        path.mkdir(exist_ok=True, parents=True)

    def fetch(self, url, digest, *, mirror=None):
        if not re.fullmatch("[0-9a-f]{64}", digest):
            raise ValueError(f"Invalid SHA-256 for {url}")
        dst = self.path / digest
        if not dst.exists():
            if self.offline:
                raise FileNotFoundError(f"Missing cached file {digest} for {url}")
            with tempfile.TemporaryDirectory(dir=self.path) as tmp:
                path = Path(tmp) / "download"
                primary = url
                if self.prefer_mirror and mirror:
                    primary, mirror = mirror, url
                try:
                    _download(primary, path)
                except subprocess.CalledProcessError as error:
                    # Shared runners can exhaust a host's HTTP quota. Only an
                    # HTTP error permits trying the same pin on another host.
                    if error.returncode != 22:
                        raise
                    if url.startswith(MAVEN_CENTRAL):
                        mirror = MAVEN_MIRROR + url.removeprefix(MAVEN_CENTRAL)
                    elif mirror:
                        self.prefer_mirror = not self.prefer_mirror
                    else:
                        raise
                    path.unlink(missing_ok=True)
                    _download(mirror, path)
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
        owner, project, ref, path = source.split("/", 3)
        return self.fetch(
            f"https://raw.githubusercontent.com/{source}",
            digest,
            mirror=f"https://cdn.jsdelivr.net/gh/{owner}/{project}@{ref}/{path}",
        )


def environment(work):
    return {"PATH": os.defpath, "HOME": str(work), "LC_ALL": "C.UTF-8"}


def check_status(proc, trace=(), status=0, stderr="", *, traceback=False):
    actual = proc.stderr
    if traceback:
        if not actual.startswith(b"Traceback (most recent call last):\n"):
            raise ValueError(f"{proc.args}: missing traceback: {actual!r}")
        actual = actual.splitlines(keepends=True)[-1]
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


def run_timed(command, *, timeout, **kwargs):
    """Block on child exit. CPython's timed wait can sleep 1 ms after pipe EOF."""

    def expired(signum, frame):
        raise subprocess.TimeoutExpired(command, timeout)

    if any(signal.getitimer(signal.ITIMER_REAL)):
        raise RuntimeError("benchmark needs the process alarm")
    # Arm only after launch so we can kill and reap the child on timeout.
    with subprocess.Popen(command, **kwargs) as child:
        previous = signal.signal(signal.SIGALRM, expired)
        try:
            signal.setitimer(signal.ITIMER_REAL, timeout)
            stdout, stderr = child.communicate()
        except BaseException:
            child.kill()
            raise
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
            signal.signal(signal.SIGALRM, previous)
        return subprocess.CompletedProcess(command, child.returncode, stdout, stderr)


def execute(job, command, work, *, env=None, trace=(), traceback=False, timeout=60):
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
            proc = run_timed(
                [*command, *args],
                cwd=job.cwd or work,
                env=env,
                stdin=inp,
                stdout=out,
                stderr=subprocess.PIPE,
                timeout=timeout,
            )
            check_status(proc, trace, job.status, job.stderr, traceback=traceback)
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
            if data.count(prefix) != job.absolute_path_count:
                raise ValueError(f"{job.name} unexpected absolute path count in {name}")
            actual = hashlib.sha256(data.replace(prefix, b"./")).hexdigest()
        else:
            actual = sha256(work / name)
        if actual != expected:
            raise ValueError(
                f"{job.name} ({command[0]}) {name}: {actual} != {expected}"
            )
    return elapsed, proc.stderr


def invoke(job, command, work, **kwargs):
    return execute(job, command, work, **kwargs)[0]


def verify_case(case, commands, work):
    """Check alternate inputs once, outside the timing samples."""
    if len(case.calls) != 1 or case.traceback not in ("", "exact", "last-line"):
        raise ValueError(f"Invalid acceptance case {case.name}")
    errors = {}
    engines = ("cpython", "imre") if case.python_only else commands
    for key in engines:
        _, errors[key] = execute(
            case, commands[key], work, traceback=bool(case.traceback) and key != "rust"
        )
    if case.traceback == "exact" and errors["imre"] != errors["cpython"]:
        raise ValueError(f"{case.name}: traceback mismatch: {errors!r}")
    return {
        "name": case.name,
        "engines": list(errors),
        "outputs": case.outputs,
        "exit_status": case.status,
        "stderr": case.stderr,
        "traceback": case.traceback,
    }


def measure_latency(args, job, work, source, flags, *, codon=False, timeout=None):
    """Time independent cold builds and runs, then a cache hit and an edit."""
    original = source.read_bytes()
    samples = {"cold_build": [], "cold_run": [], "cached_run": [], "edit_run": []}
    run = [args.compiler, "run", *flags, source]
    if not codon:
        run.append("--")
    miss, hit = ((), ()) if codon else (MISS, HIT)
    limit = {} if timeout is None else {"timeout": timeout}
    for _ in range(args.samples or 6):
        with tempfile.TemporaryDirectory() as tmp:

            def fresh_env(folder):
                env = environment(work)
                if codon:
                    # A second invocation exercises the source CLI as shipped.
                    # No claim about reuse of a native executable by that CLI.
                    return dict(
                        env,
                        XDG_CACHE_HOME=tmp + folder,
                        CODON_PYTHON="/nonexistent/imre-native-codon-libpython.so",
                    )
                return dict(env, IMRE_CACHE_DIR=tmp + folder, IMRE_CACHE_TRACE="1")

            env = fresh_env("/build")
            binary = work / "cold"
            start = time.perf_counter_ns()
            proc = subprocess.run(
                [args.compiler, "build", *flags, source, "-o", binary],
                check=False,
                cwd=work,
                env=env,
                capture_output=True,
                timeout=120 if timeout is None else timeout,
            )
            samples["cold_build"].append(time.perf_counter_ns() - start)
            check_status(proc, miss)
            invoke(job, [binary], work, **limit)
            fresh = fresh_env("/run")
            samples["cold_run"].append(
                invoke(job, run, work, env=fresh, trace=miss, **limit)
            )
            samples["cached_run"].append(
                invoke(job, run, work, env=env, trace=hit, **limit)
            )

            # Require new behavior, so stale executable or object reuse fails.
            marker = b"latency edit"
            digest = hashlib.sha256((work / "stdout").read_bytes() + marker + b"\n")
            edited = replace(job, outputs=job.outputs | {"stdout": digest.hexdigest()})
            try:
                source.write_bytes(original + b"\nprint('" + marker + b"')\n")
                samples["edit_run"].append(
                    invoke(edited, run, work, env=env, trace=miss, **limit)
                )
            finally:
                source.write_bytes(original)
    return samples


def engine_order(commands, sample):
    order = tuple(commands)
    if len(order) == 3:
        # Each permutation ends where the next starts, including warmup (-1).
        # In six samples each engine follows itself and each peer twice.
        a, b, c = order
        cycle = ((a, b, c), (c, b, a), (a, c, b), (b, a, c), (c, a, b), (b, c, a))
        return cycle[sample % len(cycle)]
    if len(order) > 3 and sample > 0:
        offset = (sample // 2) % len(order)
        order = order[offset:] + order[:offset]
    return order if sample % 2 else order[::-1]


def matched_deltas(long, control):
    return (a - b for a, b in zip(long, control, strict=True))


def ns_per_call(long, control, extra_calls):
    """Subtract the matched control before taking the median."""
    return median(matched_deltas(long, control)) / extra_calls


def format_speedup_spread(wall, control):
    """Compare engines within each sample round. Both do the same call count."""
    cp, im = (matched_deltas(wall[k], control[k]) for k in ("cpython", "imre"))
    ratios = [a / b for a, b in zip(cp, im, strict=True) if a > 0 and b > 0]
    spread = "unresolved"
    if len(ratios) >= 2:
        low, _, high = quantiles(ratios, method="inclusive")
        spread = f"{low:.2f}–{high:.2f}×"
    total = len(wall["imre"])
    if len(ratios) < total:
        spread += f" ({len(ratios)}/{total} usable)"
    return spread


def stage_source(spec, work, cache):
    pin = cache.raw(spec["source"], spec["sha256"])
    relative = Path(spec["source"].split("/", 3)[3])
    source = work / (relative if spec.get("in_tree") else relative.name)
    source.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(pin, source)
    driver = spec.get("driver")
    if driver:
        source = source.with_name(driver)
        if source.exists():
            raise ValueError(f"Driver would overwrite upstream module: {driver}")
        shutil.copyfile(HERE / driver, source)
    return source


def measure(args, spec, work, cache):
    source = stage_source(spec, work, cache)
    driver = spec.get("driver")
    binary = source.with_name("native")
    flags = ["--quiet", "--opt-level", "3", "--runtime", args.runtime]
    kernel = None
    if spec["name"] == "weblate-hash":
        kernel, cc = weblate.build_siphashc(
            args.compiler, spec["extension"], work, cache
        )
        extension = dict(
            spec["extension"],
            cc=cc,
            kernel_sha256=sha256(kernel),
            stub_sha256=sha256(weblate.STUB),
        )
    elif spec["name"] == "biopython-pwm":
        kernel, cc = biopython.build_pwm(args.compiler, work)
        extension = {
            "source": spec["source"],
            "sha256": spec["sha256"],
            "cc": cc,
            "imre_rust_object_sha256": sha256(kernel),
            "adapter_sha256": sha256(biopython.SCORER),
            "stub_sha256": sha256(biopython.STUB),
        }
    if kernel:
        flags.extend(["--extension-path", work])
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
    # A driver needs its own directory on sys.path to import the pinned module.
    commands = {
        "cpython": [sys.executable, "-Es" if driver else "-I", source],
        "imre": [binary],
    }
    if spec["name"] == "biopython-pwm":
        commands["cpython"].insert(2, "-S")  # Exclude third-party site packages.
    if spec["name"] in {"libadwaita-palette", "grpc-tracers"}:
        # Upstream uses non-raw strings with regex escapes.
        commands["cpython"].insert(2, "-Wignore::SyntaxWarning")
    launcher = None
    if "minimum" in spec or spec["name"] == "pytorch-hsa":
        launcher = work / "usage"
        subprocess.run(["cc", "-O2", USAGE, "-o", launcher], check=True, timeout=120)
    rustc = None
    for job in workloads.prepare(spec, work, cache):
        metadata = {}
        if kernel:
            metadata["extension"] = extension
        if driver:
            metadata.update(driver=driver, driver_sha256=sha256(source))
        if job.input_pins:
            metadata["input_pins"] = job.input_pins
        if job.inputs:
            metadata["input_bytes"] = sum(p.stat().st_size for p in job.inputs)
            if len(job.inputs) == 1:
                metadata["input_sha256"] = sha256(job.inputs[0])
            else:
                metadata["input_sha256_by_file"] = {
                    str(p.relative_to(work)): sha256(p) for p in job.inputs
                }
        if "cargo_bin" in spec or (job.inputs and spec["name"] != "pytorch-hsa"):
            if rustc is None:
                if "cargo_bin" in spec:
                    name = spec["cargo_bin"]
                    target = work / "target"
                    rust = target / "release" / name
                    build = [
                        "cargo",
                        "build",
                        "--locked",
                        "--release",
                        "--quiet",
                        "--no-default-features",
                        "--features",
                        name,
                        "--manifest-path",
                        HERE / "Cargo.toml",
                        "--target-dir",
                        target,
                        "--bin",
                        name,
                    ]
                    if args.offline:
                        build.append("--offline")
                else:
                    rust = work / "reference"
                    build = [
                        "rustc",
                        "--edition=2024",
                        "-O",
                        HERE / (spec["name"] + ".rs"),
                        "-o",
                        rust,
                    ]
                    if kernel:
                        build.extend(["-C", f"link-arg={kernel}"])
                start = time.perf_counter_ns()
                subprocess.run(build, stdout=subprocess.PIPE, check=True, timeout=120)
                rust_compile_ns = time.perf_counter_ns() - start
                commands["rust"] = [rust]
                rustc = subprocess.check_output(
                    ["rustc", "--version"], text=True
                ).strip()
            metadata["rustc"] = rustc
            metadata["rust_compile_ns"] = rust_compile_ns
            if spec["name"] == "weblate-hash":
                direct = job.calls[0][0] in ("bulk", "fresh-bytes")
                metadata.update(
                    speedup_goal=1 if direct else 2,
                    timed_function="siphashc.siphash" if direct else "calculate_hash",
                )
            elif spec["name"] == "biopython-pwm":
                metadata.update(
                    speedup_goal=1,
                    timed_function="_pwm.calculate",
                    filter_hits=job.calls[0][0] == "filter",
                    input_bytes=job.inputs[0].stat().st_size,  # One byte per DNA base.
                )
            elif spec["name"] == "verkko-coverage" or job.name in (
                "galaxy-fastq-64x",
                "galaxy-fastq-150bp",
            ):
                metadata.update(speedup_goal=2, rust_time_goal=1.5)
            elif job.name == "bazel-lock-32x" or spec["name"] in (
                "libvirt-pot",
                "scipy-boost",
            ):
                metadata.update(speedup_goal=2, rust_time_goal=2)
            elif job.name == "duckdb-html-64x":
                commands["rust_buffered"] = [rust, "--buffered"]
                metadata.update(
                    speedup_goal=1, rust_time_goal=2, rss_goal_kib=40 * 1024
                )
            elif "minimum" in spec or job.name in ("graphaligner", "odgi"):
                metadata["speedup_goal"] = 1
            elif job.inputs:
                metadata["speedup_goal"] = 3
                if spec["name"] in ("verkko", "odgi"):
                    metadata["rust_time_goal"] = 1.5
                elif spec["name"] == "vcflib-bed":
                    metadata["rust_time_goal"] = 2
        elif job.name in (
            "espnet",
            "vg",
            "sra-tools-32x",
            "kaldi-filt",
            "kaldi-scores",
            "glib-gunibreak",
        ):
            metadata["speedup_goal"] = 3
        if job.checks:
            metadata["checks"] = [
                verify_case(case, commands, work) for case in job.checks
            ]
        wall = {key: [] for key in commands}
        if repeats := job.repetitions:
            one_pass = job.with_passes(1)
            job = job.with_passes(repeats.passes)
            control = {key: [] for key in commands}
            timed = [(job, wall), (one_pass, control)]
            metadata["input_bytes"] *= repeats.passes
        else:
            timed = [(job, wall)]
        samples = args.samples or spec.get("samples", 6)
        for sample in range(-1, samples):
            timed.reverse()  # Alternate which member of a matched pair runs first.
            for key in engine_order(commands, sample):
                if launcher and sample < 0:
                    # Measure the fresh child with wait4 on the discarded warmup.
                    metrics = work / "metrics"
                    invoke(job, [launcher, metrics, *commands[key]], work)
                    _, kib = map(int, metrics.read_text().split())
                    if kib <= 0:
                        raise ValueError(f"invalid peak RSS for {job.name} ({key})")
                    metadata.setdefault("peak_rss_kib", {})[key] = kib
                    continue
                for case, times in timed:
                    ns = invoke(case, commands[key], work)
                    if sample >= 0:
                        times[key].append(ns)
        if repeats:
            extra = (repeats.passes - 1) * repeats.calls_per_pass
            costs = {k: ns_per_call(wall[k], control[k], extra) for k in commands}
            imre = costs["imre"]
            metadata["loop"] = {
                "passes": repeats.passes,
                "calls_per_pass": repeats.calls_per_pass,
                "control_wall_ns": control,
                "ns_per_call": costs,
                "goal_met": imre > 0
                and costs["cpython"] / imre >= metadata["speedup_goal"],
            }
        if "rust_time_goal" in metadata:
            native = median(wall["imre"])
            metadata["goals_met"] = (
                median(wall["cpython"]) / native >= metadata["speedup_goal"]
                and native / median(wall["rust"]) <= metadata["rust_time_goal"]
                and (
                    "rss_goal_kib" not in metadata
                    or metadata["peak_rss_kib"]["imre"] <= metadata["rss_goal_kib"]
                )
            )
        if "minimum" in spec:
            if job.name == spec["name"] + "-minimum":
                startup = dict(wall_ns=wall, outputs=job.outputs, **metadata)
                continue
            if job.name == spec["name"]:
                metadata["startup"] = startup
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
    print("## Upstream Python workloads")
    scripts = {job["source"] for job in result["jobs"] if "driver" not in job}
    modules = {job["source"] for job in result["jobs"] if "driver" in job}
    native_modules = {s for s in modules if s.endswith(".c")}
    extensions = {
        job["extension"]["source"] for job in result["jobs"] if "extension" in job
    }
    if result["jobs"]:
        print(
            f"\n- Unchanged standalone scripts — {len(scripts)}\n"
            f"- Unchanged imported Python modules — {len(modules - native_modules)}\n"
            f"- Unchanged imported C extensions — {len(extensions)}\n"
            f"- Timed jobs with verified outputs — {len(result['jobs'])}"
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
            label, source = job["name"], job["source"]
            if job.get("timed_function") == "siphashc.siphash":
                label += " (direct extension call)"
                source = job["extension"]["source"] + "/siphashc.c"
            elif source in native_modules:
                label += " (direct extension call)"
            elif "driver" in job:
                label += " (imported module)"
            print(
                f"| {link(source, label)} | {job['calls']} | "
                f"{cp / 1e6:.2f} | {native / 1e6:.2f} | {speed} | {cost / 1e6:.0f} | {payback} |"
            )
    loops = [job for job in result["jobs"] if "loop" in job]
    if loops:
        print("\n### Extension call loops\n")
        print(
            "Median ns per call after subtracting a matched one-pass run. "
            "Warm jobs reuse the input. Fresh jobs split it on every pass. "
            "All jobs store the results. "
            "The range shows the middle half of paired CPython / Imre speedups.\n"
        )
        print(
            "| Job | Function and input | CPython | Imre | Rust | CPython / Imre | Middle half | Imre / Rust | CPython goal |"
        )
        print("|---|---|---:|---:|---:|---:|---:|---:|---:|")
        for job in loops:
            loop = job["loop"]
            cp, im, rs = (loop["ns_per_call"][k] for k in ("cpython", "imre", "rust"))
            speed = f"{cp / im:.2f}×" if min(cp, im) > 0 else "unresolved"
            ratio = f"{im / rs:.2f}×" if min(im, rs) > 0 else "unresolved"
            goal = "met" if loop["goal_met"] else "**missed**"
            inputs = "Fresh" if job["name"].endswith("-fresh") else "Warm"
            if function := job.get("timed_function"):
                inputs = f"`{function}` ({inputs.lower()})"
                if job.get("filter_hits"):
                    inputs += " + hit list"
            spread = format_speedup_spread(job["wall_ns"], loop["control_wall_ns"])
            print(
                f"| {job['name']} | {inputs} | {cp:.1f} | {im:.1f} | {rs:.1f} | {speed} | "
                f"{spread} | {ratio} | {job['speedup_goal']}× {goal} |"
            )
        print()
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
    timed = [job for job in references if "input_bytes" not in job]
    if timed:
        print("\n### Standalone wall time against Rust\n")
        print("| Job | CPython ms | Imre ms | Rust ms | Imre / Rust |")
        print("|---|---:|---:|---:|---:|")
        for job in timed:
            cp, native, rust = (
                median(job["wall_ns"][k]) / 1e6 for k in ("cpython", "imre", "rust")
            )
            print(
                f"| {job['name']} | {cp:.2f} | {native:.2f} | {rust:.2f} | {native / rust:.2f}× |"
            )
    references = [job for job in references if "input_bytes" in job]
    if references:
        print("\n### Throughput against Rust\n")
        print(
            "Throughput uses total input MB per wall second. Lower Imre / Rust time is better.\n"
        )
        if any(job["name"] == "verkko" for job in references):
            print(
                "Verkko read selection uses four files per job, with 40,000 or 120,000 alignments.\n"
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
    profiled = [job for job in result["jobs"] if "peak_rss_kib" in job]
    if any("startup" in job for job in profiled):
        print("\n### Startup and build time\n")
        print("Startup uses the same program on minimum input. Times are in ms.\n")
        print("| Script | CPython | Imre | Rust | Imre build | Rust build |")
        print("|---|---:|---:|---:|---:|---:|")
        for job in profiled:
            if "startup" in job:
                timings = job["startup"]["wall_ns"]
                cp, native, rust = (
                    median(timings[k]) / 1e6 for k in ("cpython", "imre", "rust")
                )
                print(
                    f"| {job['name']} | {cp:.2f} | {native:.2f} | {rust:.2f} | "
                    f"{job['compile_ns'] / 1e6:.0f} | {job['rust_compile_ns'] / 1e6:.0f} |"
                )
    if profiled:
        print("\n### Peak memory\n")
        print("Peak RSS in MiB on a separate warmup process.\n")
        print("| Job | Input MiB | CPython | Imre | Rust |")
        print("|---|---:|---:|---:|---:|")
        for job in profiled:
            peaks = job["peak_rss_kib"]
            values = " | ".join(
                f"{peaks[k] / 1024:.2f}" if k in peaks else "—"
                for k in ("cpython", "imre", "rust")
            )
            print(f"| {job['name']} | {job['input_bytes'] / 2**20:.2f} | {values} |")
        for job in profiled:
            if "rust_buffered" in job["wall_ns"]:
                peak = job["peak_rss_kib"]["rust_buffered"] / 1024
                ms = median(job["wall_ns"]["rust_buffered"]) / 1e6
                print(
                    f"\nThe {job['name']} Rust control builds the whole header in memory "
                    f"({ms:.2f} ms, {peak:.2f} MiB peak). The goal uses streaming Rust."
                )
            if "goals_met" in job:
                rss = ""
                if "rss_goal_kib" in job:
                    rss = f", ≤{job['rss_goal_kib'] // 1024} MiB peak"
                verdict = "met" if job["goals_met"] else "**missed**"
                print(
                    f"\n{job['name']} {verdict} the goals for this run "
                    f"(≥{job['speedup_goal']}× CPython speed, ≤{job['rust_time_goal']}× Rust time{rss})."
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
    original = {row.get("workload") for row in challenge}
    timings = [
        median(job["wall_ns"]["cpython"]) / median(job["wall_ns"]["imre"])
        for job in result["jobs"]
        if job["name"] in original
    ]
    if timings:
        print(
            f"Geometric mean speedup over CPython across {len(timings)} original jobs, excluding builds, is {geometric_mean(timings):.2f}×."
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


def catalogue():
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
    return specs, scripts, sample, challenge


def main():
    specs, scripts, sample, challenge = catalogue()
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--compiler", default="target/release/imre")
    p.add_argument(
        "--runtime", type=Path, default=Path("target/release/libimre_runtime.a")
    )
    p.add_argument("--clang", help="Override the native toolchain and skip CLI latency")
    p.add_argument("--cpu", type=int)
    p.add_argument("--samples", type=int, help="Override the per-workload sample count")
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
    if args.output.exists() or (
        args.samples is not None and (args.samples < 2 or args.samples % 2)
    ):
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
            if f.suffix in (".toml", ".py", ".rs") or f.name == "Cargo.lock"
        },
    }
    result["harness_sha256"]["../catalog_process_usage.c"] = sha256(USAGE)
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
