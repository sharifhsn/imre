"""Run consumers of pinned PyPI wheels with CPython and standalone native builds."""

import argparse
import json
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path
from random import Random
from statistics import median
from tempfile import TemporaryDirectory
from time import perf_counter_ns

HERE = Path(__file__).resolve().parent
PINS = HERE / "requirements.txt"


def install(cache, site, offline):
    pip = [sys.executable, "-m", "pip", "--disable-pip-version-check", "-q"]
    wheels = [
        "--only-binary=:all:",
        "--platform=any",
        "--no-deps",
        "--require-hashes",
        "-r",
        PINS,
    ]
    if not offline:
        subprocess.run([*pip, "download", "--dest", cache, *wheels], check=True)
    install = [*pip, "install", "--no-index", "--find-links", cache, "--no-compile"]
    subprocess.run([*install, "--target", site, *wheels], check=True)


def execute(command, env, expected, work):
    start = perf_counter_ns()
    proc = subprocess.run(command, cwd=work, env=env, capture_output=True, timeout=60)
    elapsed = (perf_counter_ns() - start) / 1e6
    if proc.returncode or proc.stderr or proc.stdout != expected:
        raise ValueError(
            f"{command[0]} exited {proc.returncode}, stderr {proc.stderr[:500]!r}, "
            f"stdout {proc.stdout[:500]!r}, expected {expected!r}"
        )
    return elapsed


def refusal(command):
    proc = subprocess.run(command, capture_output=True, text=True, timeout=60)
    if not proc.returncode:
        return None
    if proc.returncode == 1 and re.match(
        r"^.+\.py:[1-9]\d*:[1-9]\d*: Imre: \S", proc.stderr
    ):
        return proc.stderr.partition("\n")[0]
    raise ValueError(f"check exited {proc.returncode}: {proc.stderr[:500]}")


def probes(catalog):
    """Installed packages take precedence over built-in modules in package mode."""
    for package, cases in catalog.items():
        for api, case in cases.items():
            name = f"{package}.{api}"
            required = case.get("required")
            if required == "intrinsic":
                # Keep the installed-source probe and its diagnostic independent.
                yield package, name, case, None
                yield package, f"{name}.standalone", case, required
            else:
                yield package, name, case, required


def compare(args, case, work, site, *, standalone):
    script = work / "consumer.py"
    script.write_text(case["source"], encoding="utf-8")
    if "input_bytes" in case:
        (work / "input.bin").write_bytes(Random(0).randbytes(case["input_bytes"]))
    env = {"HOME": str(work), "PATH": os.defpath, "LC_ALL": "C.UTF-8"}
    if "LD_LIBRARY_PATH" in os.environ:
        env["LD_LIBRARY_PATH"] = os.environ["LD_LIBRARY_PATH"]
    python = [sys.executable, "-P", "-S", script]
    py_env = dict(env, PYTHONPATH=str(site))
    expected = case["output"].encode()
    execute(python, py_env, expected, work)

    check = [args.compiler, "check", script, "--reachable-only"]
    search = [] if standalone else ["--site-packages", site]
    if diagnostic := refusal([*check, *search]):
        return {
            "status": "refused",
            "diagnostic": diagnostic.replace(str(work.parent), "."),
        }

    # Imre provides some APIs directly, so also try checking without the wheels.
    status = "wheel" if not standalone and refusal(check) else "intrinsic"
    binary = work / "native"
    build = [args.compiler, "build", script, *search, "--no-cache", "--opt-level", "3"]
    if args.runtime:
        build.extend(["--runtime", args.runtime])
    if args.clang:
        build.extend(["--clang", args.clang])
    subprocess.run([*build, "-o", binary, "-q"], check=True, timeout=120)
    execute([binary], env, expected, work)

    commands = {"cpython": (python, py_env), "imre": ([binary], env)}
    if "rust" in case:
        reference = work / "reference"
        subprocess.run(
            ["rustc", "-O", HERE / case["rust"], "-o", reference], check=True, timeout=120
        )
        execute([reference], env, expected, work)
        commands["rust"] = ([reference], env)

    times = {key: [] for key in commands}
    order = list(commands)
    for _ in range(args.samples):
        for key in order:
            times[key].append(execute(*commands[key], expected, work))
        order.append(order.pop(0))
    result = {
        "status": status,
        "ms": times,
        "speedup": median(times["cpython"]) / median(times["imre"]),
    }
    if "rust" in times:
        result["imre_over_rust"] = median(times["imre"]) / median(times["rust"])
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=Path("target/release/imre"))
    parser.add_argument("--runtime", type=Path)
    parser.add_argument("--clang")
    parser.add_argument(
        "--cache", type=Path, default=HERE.parent / "local" / "packages"
    )
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--samples", type=int, default=4)
    parser.add_argument("--output", type=Path)
    parser.add_argument(
        "--baseline", action="store_true", help="Allow refusals on older compilers"
    )
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("--samples must be positive")
    if sys.implementation.name != "cpython" or sys.version_info[:2] != (3, 14):
        parser.error("run with CPython 3.14")

    catalog = tomllib.loads((HERE / "cases.toml").read_text())
    pins = {line.split("==")[0] for line in PINS.read_text().splitlines()}
    if catalog.keys() != pins:
        parser.error(f"missing pins or consumers: {catalog.keys() ^ pins}")

    report = {}
    matched = set()
    failures = []
    with TemporaryDirectory() as tmp:
        site = Path(tmp) / "site"
        install(args.cache, site, args.offline)
        for package, name, case, required in probes(catalog):
            work = Path(tmp) / name
            work.mkdir()
            try:
                result = compare(
                    args, case, work, site, standalone=required == "intrinsic"
                )
            except (OSError, ValueError, subprocess.SubprocessError) as error:
                result = {"status": "error", "diagnostic": str(error)}
            report[name] = result
            status = result["status"]
            if status == "wheel":
                matched.add(package)
            if status == "error" or (
                not args.baseline and required is not None and required != status
            ):
                failures.append(name)
            if "speedup" in result:
                detail = f"{result['speedup']:.2f}x"
                if "imre_over_rust" in result:
                    detail += f", Imre/Rust time {result['imre_over_rust']:.2f}x"
            else:
                detail = result["diagnostic"]
            print(f"{name}: {status} {detail}", flush=True)
    print(f"Compiled wheel sources: {len(matched)}/{len(catalog)}")
    if args.output:
        args.output.write_text(json.dumps(report, indent=2) + "\n")
    if failures:
        raise SystemExit("Failed: " + ", ".join(failures))


if __name__ == "__main__":
    main()
