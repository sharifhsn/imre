"""Measure isolated compiler invocations and check the binaries they produce.

The public build and check commands are the only interface to the compiler.
The reference program always runs under this script's CPython.
"""
from __future__ import annotations

import argparse
from dataclasses import dataclass
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import signal
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
CASES = ("primes", "go", "ast", "black")
EDIT = b"print(207)"
LIMIT = 600


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def fingerprint(path: Path) -> dict:
    with path.open("rb") as source:
        return {"bytes": path.stat().st_size, "sha256": hashlib.file_digest(source, "sha256").hexdigest()}


@dataclass
class Run:
    stats: dict
    out: bytes
    err: bytes


def execute(args: list, cwd: Path, env: dict, timer: Path) -> Run:
    """One fresh process group, GNU time's maximum RSS in KiB, raw output."""
    usage = cwd / "usage"
    usage.unlink(missing_ok=True)
    start = time.perf_counter_ns()
    with subprocess.Popen(
        [timer, "-o", usage, "-f", "%U %S %M", "--", *args],
        cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True,
    ) as proc:
        try:
            out, err = proc.communicate(timeout=LIMIT)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.communicate()
            return Run({"status": "timeout", "timeout_s": LIMIT}, b"", b"")
    wall = time.perf_counter_ns() - start
    user, system, peak = usage.read_text().splitlines()[-1].split()
    return Run(
        {"status": proc.returncode, "wall_ns": wall, "user_s": float(user),
         "system_s": float(system), "peak_kib": int(peak)},
        out, err,
    )


def output(raw: bytes, timed: bool, edited: bool) -> bytes:
    """Validate and remove just the variable timer field. Retain the edit marker."""
    marker = b"207\n" if edited else b""
    if marker and not raw.endswith(marker):
        raise ValueError("edited executable did not print the edit marker")
    if not timed:
        return raw
    before = raw.removesuffix(marker)
    if not before.endswith(b"\n"):
        raise ValueError("missing final newline on timer")
    data, sep, timer = before[:-1].rpartition(b"\n")
    if not sep or not data or not math.isfinite(float(timer)) or float(timer) < 0:
        raise ValueError("invalid timer")
    return data + sep + marker


def problem(run: Run, directory: Path, inputs: list[Path]) -> dict:
    message = run.err.decode(errors="replace").strip().splitlines()
    result = {"status": run.stats["status"]}
    if message:
        line = message[0]
        for path in [directory, *inputs]:
            line = line.replace(str(path), "<input>")
        result["diagnostic"] = line[:500]
    return result


def profile(name, opts, mode, work):
    env = dict(os.environ, IMRE_CACHE_DIR=str(work / "cache"), PYTHONHASHSEED="0")
    for k in ("IMRE_STAGES", "IMRE_IR_DUMP", "IMRE_CACHE_TRACE", "PYTHONPATH"):
        env.pop(k, None)
    timed = name in {"primes", "go"}
    inputs = []
    app_args = ["5000"] if name == "primes" else []
    flags = ["--reachable-only"]
    if name == "black":
        site = opts.black / "site"
        inputs = [opts.black]
        src = site / "black" / "__main__.py"
        flags += ["--module-root", site, "--site-packages", site, "--stdlib-dir", opts.black / "stdlib"]
        app_args = ["--code", "x=1+ 2"]
    else:
        src = work / "program.py"
        if timed:
            src.write_bytes((opts.apps / name / "python.py").read_bytes())
        else:
            src.write_bytes((ROOT / "tests/fixtures/expressions/python_ast.py").read_bytes())

    def invoke(args):
        return execute(args, work, env, opts.time)

    def reference():
        command = [sys.executable, "-IB", src, *app_args]
        if name == "black":
            command = [sys.executable, "-BS", "-m", "black", *app_args]
            return execute(command, work, dict(env, PYTHONPATH=str(site)), opts.time)
        return invoke(command)

    data = {"name": name, "policy": mode, "source": fingerprint(src), "args": app_args}
    oracle = reference()
    data["cpython"] = oracle.stats
    if oracle.stats["status"]:
        data["error"] = problem(oracle, work, inputs)
        return data
    expected = output(oracle.out, timed, False)
    data["expected_sha256"] = digest(expected)
    if mode == "python":
        check = execute([opts.compiler, "check", src, *flags], work,
                        dict(env, IMRE_CACHE_DIR=str(work / "check-cache")), opts.time)
        data["check"] = check.stats
        if check.stats["status"]:
            data["check_error"] = problem(check, work, inputs)
    options = ["--opt-level", "3", "--quiet", "-C", "int-overflow=" + mode]
    for arg in ("runtime", "clang"):
        if (path := getattr(opts, arg)) is not None:
            options += ["--" + arg, path]

    steps = data["steps"] = {}
    for phase in (("cold", "repeat") if name == "black" else ("cold", "repeat", "edit")):
        edited = phase == "edit"
        if edited:
            src.write_bytes(src.read_bytes() + b"\n" + EDIT + b"\n")
            data["edit_source"] = fingerprint(src)
            after = reference()
            if after.stats["status"]:
                data["error"] = problem(after, work, inputs)
                break
            oracle = after
            expected = output(after.out, timed, True)
            data["edit_expected_sha256"] = digest(expected)
        binary = work / "app"
        binary.unlink(missing_ok=True)
        build_env = dict(env, IMRE_CACHE_TRACE="1") if opts.cache_trace else env
        built = execute([opts.compiler, "build", src, *flags, *options, "-o", binary],
                        work, build_env, opts.time)
        record = steps[phase] = {"compile": built.stats}
        if opts.cache_trace:
            prefix = ("imre cache ", "imre object ")
            lines = built.err.decode(errors="replace").splitlines()
            record["cache"] = [line for line in lines if line.startswith(prefix)]
            built.err = "\n".join(line for line in lines if not line.startswith(prefix)).encode()
        if built.stats["status"]:
            data["error"] = problem(built, work, inputs)
            break
        record["binary"] = fingerprint(binary)
        native = invoke([binary, *app_args])
        record["native"] = native.stats
        if native.stats["status"]:
            data["error"] = problem(native, work, inputs)
            break
        try:
            actual = output(native.out, timed, edited)
        except ValueError as exc:
            data["error"] = {"status": "invalid output", "diagnostic": str(exc)}
            break
        record["result_sha256"] = digest(actual)
        if actual != expected or native.err != oracle.err:
            data["error"] = {"status": "output mismatch", "stderr_sha256": digest(native.err)}
            break
    return data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("compiler", "output"):
        parser.add_argument("--" + flag, type=Path, required=True)
    parser.add_argument("--apps", type=Path)
    parser.add_argument("--black", type=Path)
    parser.add_argument("--cache-trace", action="store_true")
    parser.add_argument("--clang", type=Path)
    parser.add_argument("--runtime", type=Path)
    parser.add_argument("--time", type=Path, default=Path("/usr/bin/time"))
    parser.add_argument("--case", action="append", choices=CASES)
    args = parser.parse_args()
    cases = args.case or CASES
    if "black" in cases and args.black is None:
        parser.error("Black requires --black pointing at the site and stdlib parent")
    if set(cases) & {"primes", "go"} and args.apps is None:
        parser.error("Go and primes require --apps pointing at the integer_modes.py sources")
    for key, value in vars(args).items():
        if isinstance(value, Path):
            setattr(args, key, value.absolute())
    if args.output.exists():
        parser.error("choose a new report file")
    tools = {key: fingerprint(getattr(args, key)) for key in ("compiler", "clang", "runtime")
             if getattr(args, key) is not None}
    tools["python"] = fingerprint(Path(sys.executable))
    if args.clang is None:
        for tool in ("clang", "ld.lld"):
            exe = args.compiler.resolve().parent / "imre-toolchain/bin" / tool
            if exe.is_file():
                tools["bundled_" + tool] = fingerprint(exe)
    report = {"schema": 1, "cpu": sorted(os.sched_getaffinity(0)), "machine": platform.machine(),
              "python": platform.python_version(), "tools": tools, "results": []}
    for name in cases:
        for mode in (("python", "wrap64") if name in {"go", "primes"} else ("python",)):
            with tempfile.TemporaryDirectory() as tmp:
                row = profile(name, args, mode, Path(tmp))
                report["results"].append(row)
            print(name, mode, row.get("error", "ok"), flush=True)
    with args.output.open("x") as out:
        json.dump(report, out, indent=2)
        out.write("\n")
    return int(any("error" in r or "check_error" in r for r in report["results"]))


if __name__ == "__main__":
    raise SystemExit(main())
