"""Compare stock Black on pinned, fresh copies of real Python files."""

import argparse
import hashlib
import itertools
import json
import os
import platform
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from statistics import median

import corpus

PINS = {
    "black-26.12.0-py3-none-any.whl": "d32b0d93fc87c254d8e6697eb17d1704ccd15447694f1391b2c27795de7c6192",
    "click-8.5.1-py3-none-any.whl": "8bb5376d2006950386f8c6427613334a2acadc5f559cb80e638d00b4df957e37",
    "mypy_extensions-1.2.0-py3-none-any.whl": "993e7a20aa5671eb41a7132cf555af30062da99729601601b9a8382b11cae768",
    "packaging-26.4-py3-none-any.whl": "81383611a09c1bc0b08b76e0fd5829d7c6824c65b27a6aee339da133f4233ea2",
    "pathspec-1.1.1-py3-none-any.whl": "a00ce642f577bf7f473932318056212bc4f8bfdf53128c78bbd5af0b9b20b189",
    "platformdirs-4.16.0-py3-none-any.whl": "b1e850499b77dd0c1d949a34c72f54efa964c59e66eb94bcc9ea05ceeb33dc18",
    "pytokens-0.4.1-py3-none-any.whl": "26cef14744a8385f35d0e095dc8b3a7583f6c953c2e3d269c7f82484bf5ad2de",
}


def files(tree: Path) -> dict:
    snapshot = {}
    for p in sorted(tree.rglob("*")):
        if p.is_symlink():
            raise ValueError(f"symlink in formatter output: {p}")
        if p.is_dir():
            continue
        mode = p.stat().st_mode
        if not stat.S_ISREG(mode):
            raise ValueError(f"unexpected file type: {p}")
        snapshot[p.relative_to(tree).as_posix()] = {
            "bytes": p.stat().st_size,
            "sha256": corpus.digest(p),
            "mode": stat.S_IMODE(mode),
        }
    return snapshot


def fingerprint(data):
    return hashlib.sha256(json.dumps(data, sort_keys=True).encode()).hexdigest()


def stage(wheels: Path, site: Path):
    import zipfile

    site.mkdir()
    for name, expected in PINS.items():
        path = wheels / name
        if corpus.digest(path) != expected:
            raise ValueError(f"wheel hash mismatch for {name}")
        with zipfile.ZipFile(path) as z:
            for key in z.namelist():
                item = Path(key)
                if item.is_absolute() or ".." in item.parts or "\\" in key:
                    raise ValueError(f"invalid wheel path: {key}")
                if z.getinfo(key).is_dir():
                    continue
                dst = site / item
                dst.parent.mkdir(parents=True, exist_ok=True)
                with dst.open("xb") as f:
                    f.write(z.read(key))
    return files(site)


def environment(work: Path):
    return {
        "PATH": os.defpath,
        "HOME": str(work),
        "XDG_CACHE_HOME": str(work / "cache"),
        "XDG_CONFIG_HOME": str(work / "config"),
        "BLACK_CACHE_DIR": str(work / "black-cache"),
        "NO_COLOR": "1",
        "PYTHONHASHSEED": "0",
        "PYTHON_COLORS": "0",
        "COLUMNS": "80",
        "LC_ALL": "C.UTF-8",
        "RAYON_NUM_THREADS": "1",
        "OMP_NUM_THREADS": "1",
        "PYTHONDONTWRITEBYTECODE": "1",
        "PYTHONNOUSERSITE": "1",
    }


def run(args, cwd, env, stdin=b""):
    start = time.perf_counter_ns()
    result = subprocess.run(
        args,
        env=env,
        cwd=cwd,
        input=stdin,
        capture_output=True,
        timeout=3600,
        check=False,
    )
    elapsed = time.perf_counter_ns() - start
    if result.returncode != 0 or result.stderr or result.stdout:
        raise RuntimeError(
            f"{args[0]} exited {result.returncode} with stdout {result.stdout[:512]!r} and stderr {result.stderr[:1024]!r}"
        )
    return elapsed


def invoke(base, repo, inputs, engine, executable, site, *, recheck):
    with tempfile.TemporaryDirectory(dir=base) as temp:
        work = Path(temp)
        tree = work / "project"
        tree.mkdir()
        for relative, meta in inputs.items():
            src = repo / relative
            path = tree / relative
            data = src.read_bytes()
            if hashlib.sha256(data).hexdigest() != meta["sha256"]:
                raise ValueError(f"source changed: {src}")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
            path.chmod(0o644)
        env = environment(work)
        cfg = work / "pyproject.toml"
        cfg.write_bytes(b"[tool.black]\nline-length = 88\n")
        if engine == "ruff":
            cmd = [
                executable,
                "format",
                "--quiet",
                "--isolated",
                "--no-cache",
                "--line-length",
                "88",
                "--target-version",
                "py314",
            ]
        else:
            if engine == "cpython":
                env["PYTHONPATH"] = str(site)
                cmd = [executable, "-BSP", site / "black/__main__.py"]
            else:
                cmd = [executable]
            cmd += [
                "--quiet",
                "--no-cache",
                "--workers",
                "1",
                "--safe",
                "--config",
                cfg,
            ]
        paths = sorted(inputs)
        elapsed = run([*cmd, *paths], tree, env)
        after = files(tree)
        if set(after) != set(inputs):
            raise ValueError(f"{engine} added or removed paths")
        if recheck:
            run([*cmd, "--check", *paths], tree, env)
            if files(tree) != after:
                raise ValueError(f"{engine} check modified the tree")
        return after, elapsed


def changed(a, b):
    if set(a) != set(b):
        raise ValueError("input and output inventories differ")
    return [name for name in a if a[name]["sha256"] != b[name]["sha256"]]


def record(path, data):
    tmp = path.with_suffix(path.suffix + ".tmp")
    with tmp.open("x", encoding="utf-8", newline="\n") as f:
        json.dump(data, f, indent=2)
        f.write("\n")
    tmp.replace(path)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--inputs", type=Path, required=True)
    p.add_argument("--wheels", type=Path, required=True)
    p.add_argument(
        "--manifest", type=Path, default=Path(__file__).with_name("inputs.json")
    )
    p.add_argument("--output", type=Path, required=True)
    p.add_argument("--compiler", type=Path)
    p.add_argument("--runtime", type=Path)
    p.add_argument("--clang", type=Path)
    p.add_argument("--stdlib", type=Path)
    p.add_argument("--ruff", type=Path)
    p.add_argument("--samples", type=int, default=0)
    p.add_argument("--cpu", type=int)
    p.add_argument("--python-only", action="store_true")
    a = p.parse_args()
    if sys.version_info[:3] != (3, 14, 5):
        p.error("use CPython 3.14.5")
    if a.output.exists() or a.output.is_symlink():
        p.error("output exists")
    if a.python_only and any(
        (a.compiler, a.runtime, a.clang, a.stdlib, a.ruff, a.samples)
    ):
        p.error("--python-only records unmeasured reference output")
    if not a.python_only and not all((a.compiler, a.runtime, a.clang, a.stdlib)):
        p.error(
            "supply the Imre compiler, runtime, clang and CPython stdlib or use --python-only"
        )
    if a.samples < 0 or a.samples and (a.samples % 6 or not a.ruff or a.cpu is None):
        p.error("timing requires --ruff, --cpu and a positive multiple of six rounds")
    if a.cpu is not None:
        if a.cpu not in os.sched_getaffinity(0):
            p.error("selected CPU not available")
        os.sched_setaffinity(0, {a.cpu})
    projects = corpus.verify(a.inputs, a.manifest)
    report = {
        "complete": False,
        "reference_only": a.python_only,
        "platform": platform.platform(),
        "python": sys.version,
        "affinity": sorted(os.sched_getaffinity(0))
        if hasattr(os, "sched_getaffinity")
        else None,
        "input_sha256": corpus.digest(a.manifest),
        "harness_sha256": corpus.digest(Path(__file__)),
        "wheels": PINS,
        "programs": {},
        "samples": a.samples,
        "cases": {},
    }
    with tempfile.TemporaryDirectory() as root:
        work = Path(root).resolve()
        site = work / "site"
        before = stage(a.wheels, site)
        report["site"] = fingerprint(before)
        report["entry"] = before["black/__main__.py"]["sha256"]
        programs = {"cpython": Path(sys.executable).resolve()}
        if not a.python_only:
            binary = work / "__main__.py"
            report["build"] = {
                k: corpus.digest(getattr(a, k))
                for k in ("compiler", "runtime", "clang")
            }
            cmd = [
                a.compiler.resolve(),
                "build",
                site / "black/__main__.py",
                "--site-packages",
                site,
                "--stdlib-dir",
                a.stdlib.resolve(),
                "--no-cache",
                "--opt-level",
                "3",
                "--clang",
                a.clang.resolve(),
                "--runtime",
                a.runtime.resolve(),
                "-o",
                binary,
            ]
            result = subprocess.run(
                cmd,
                cwd=work,
                env=environment(work),
                capture_output=True,
                timeout=3600,
                check=False,
            )
            report["build"].update(
                exit=result.returncode,
                diagnostic=result.stderr.decode(errors="replace").replace(
                    str(work), "<scratch>"
                ),
            )
            record(a.output, report)
            if result.returncode:
                sys.exit(
                    f"native compiler rejected the original entry point. See {a.output}"
                )
            programs["imre"] = binary
        if a.ruff:
            programs["ruff"] = a.ruff.resolve()
            report["ruff_version"] = subprocess.check_output(
                [programs["ruff"], "--version"], text=True
            ).strip()
        report["programs"] = {k: corpus.digest(v) for k, v in programs.items()}
        for repo, project in projects.items():
            inputs = project["files"]
            row = report["cases"][repo] = {
                "outputs": {},
                "changed": {},
                "measurements": [],
            }

            def sample(engine, *, recheck=False, repo=repo, inputs=inputs):
                return invoke(
                    work,
                    a.inputs / repo,
                    inputs,
                    engine,
                    programs[engine],
                    site,
                    recheck=recheck,
                )

            for name in programs:
                output, _ = sample(name, recheck=True)
                row["outputs"][name] = output
                row["changed"][name] = changed(inputs, output)
                print(
                    repo,
                    name,
                    "checked",
                    len(output),
                    "changed",
                    len(row["changed"][name]),
                    flush=True,
                )
                record(a.output, report)
                if name == "imre" and output != row["outputs"]["cpython"]:
                    raise ValueError(f"Black output or file modes differ for {repo}")
                if name == "ruff":
                    row["ruff_differs_from_black"] = changed(
                        output, row["outputs"]["cpython"]
                    )
            orders = list(itertools.permutations(programs))
            for i in range(a.samples):
                times = {}
                for name in orders[i % len(orders)]:
                    output, duration = sample(name)
                    if output != row["outputs"][name]:
                        raise ValueError(
                            f"{repo} {name} produced different output in round {i}"
                        )
                    times[name] = duration
                row["measurements"].append(times)
                record(a.output, report)
            if a.samples:
                row["wall_median_ns"] = {
                    name: median(t[name] for t in row["measurements"])
                    for name in programs
                }
        # Black may create grammar caches. Validate every wheel file on disk.
        after = files(site)
        if any(after.get(k) != v for k, v in before.items()):
            raise ValueError("wheel files changed")
        if report["programs"] != {k: corpus.digest(v) for k, v in programs.items()}:
            raise ValueError("measured executables changed")
    corpus.verify(a.inputs, a.manifest)
    report["complete"] = True
    record(a.output, report)


if __name__ == "__main__":
    main()
