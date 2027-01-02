"""Compare Linux AddressSanitizer linking choices with a fixed instrumented object.

Also measure complete fresh Imre builds of the same case. Neither timing
includes running the resulting binary, which is checked after every build.
"""

import argparse
import hashlib
import json
import os
import platform
import resource
import runpy
import statistics
import subprocess
import sys
import tempfile
import textwrap
import time
from pathlib import Path

TESTS = Path(__file__).resolve().parents[2] / "tests" / "rewrite"
CASE = "attr-reflect-raises"
MODES = ("bfd-static", "bfd-shared", "lld-shared", "lld-static")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def checked(cmd, **kwargs):
    return subprocess.run(cmd, check=True, capture_output=True, timeout=180, **kwargs)


def timed(cmd, dest, expected):
    cpu = resource.getrusage(resource.RUSAGE_CHILDREN)
    start = time.perf_counter_ns()
    proc = checked(cmd)
    wall = time.perf_counter_ns() - start
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    if proc.stderr:
        raise ValueError(proc.stderr)
    check = checked([dest])
    if check.stdout != expected or check.stderr:
        raise ValueError(check)
    symbols = checked(["readelf", "--dyn-syms", "--wide", dest]).stdout
    if b"__asan_init" not in symbols:
        raise ValueError("missing AddressSanitizer instrumentation")
    return {
        "wall_ns": wall,
        "cpu_us": round(
            (after.ru_utime + after.ru_stime - cpu.ru_utime - cpu.ru_stime) * 1e6
        ),
        "bytes": dest.stat().st_size,
        "shared": b"libclang_rt.asan" in checked(["readelf", "-d", dest]).stdout,
    }


def run(opts, folder):
    native = runpy.run_path(str(TESTS / "native.py"))
    source = textwrap.dedent(native["SAME"][CASE])
    file = folder / "case.py"
    file.write_text(source)
    dest = folder / "output"
    cpp = folder / "generated.cc"
    obj = folder / "program.o"
    reference = checked([sys.executable, "-IB", file]).stdout
    compiler = opts.compiler.resolve()
    clang = opts.clang
    runtime = checked([clang, "--print-runtime-dir"]).stdout.strip().decode()
    tools = [clang, "ld.bfd", "ld.lld"]
    info = {
        "rounds": opts.rounds,
        "cpu_affinity": sorted(os.sched_getaffinity(0)),
        "python": platform.python_version(),
        "versions": [
            checked([tool, "--version"]).stdout.splitlines()[0].decode()
            for tool in tools
        ],
        "compiler": sha(compiler.read_bytes()),
        "source": sha(file.read_bytes()),
        "case": CASE,
        "reference": reference.decode(),
    }
    os.environ.pop("IMRE_TIMINGS", None)
    os.environ["IMRE_SAN_CLANG"] = clang
    os.environ["ASAN_OPTIONS"] = "detect_leaks=0:abort_on_error=1"
    base = [
        compiler,
        "build",
        file,
        "--quiet",
        "--opt-level",
        "0",
        "--ubsan",
        "--no-cache",
        "-o",
        dest,
        "--clang",
    ]
    # This fixture exercises C++ exception regions and managed allocation.
    checked([*base, clang, "--emit-c", cpp])
    sanitize = ["-fsanitize=address", "-fno-omit-frame-pointer"]
    compile_args = [
        *sanitize,
        "-std=gnu++20",
        "-x",
        "c++",
        "-fexceptions",
        "-nostdinc++",
        "-ffp-contract=off",
        "-fno-fast-math",
        "-fno-math-errno",
        "-fno-builtin-pow",
        "-fno-builtin-log",
        "-ffunction-sections",
        "-fdata-sections",
        "-O0",
        "-fsanitize=undefined,float-cast-overflow",
        "-fsanitize-trap=all",
    ]
    checked([clang, *compile_args, "-c", "-", "-o", obj], input=cpp.read_bytes())
    info["object"] = sha(obj.read_bytes())
    commands = {}
    for mode in MODES:
        linker, variant = mode.split("-")
        flags = [*sanitize, "-fuse-ld=" + linker]
        if linker == "lld":
            flags.append("-Wl,--threads=1")
        if variant == "shared":
            flags.extend(["-shared-libasan", "-Xlinker", "-rpath", "-Xlinker", runtime])
        commands[mode] = [
            clang,
            *flags,
            obj,
            "-Wl,--gc-sections",
            "-lstdc++",
            "-l:libgc.so.1",
            "-lm",
            "-o",
            dest,
        ]
    initial = folder / "clang-static"
    initial.write_text(
        '#!/bin/sh\nexec "$IMRE_SAN_CLANG" -fsanitize=address -fno-omit-frame-pointer -fuse-ld=bfd "$@"\n'
    )
    initial.chmod(0o700)
    stages = {
        "link": commands,
        "build": {
            "bfd-static": [*base, initial],
            "lld-shared": [*base, TESTS / "clang-asan"],
        },
    }
    for name, builds in stages.items():
        samples = {k: [] for k in builds}
        for i in range(opts.rounds):
            for k in reversed(builds) if i % 2 else builds:
                row = timed(builds[k], dest, reference)
                if row["shared"] != k.endswith("shared"):
                    raise ValueError((k, row))
                samples[k].append(row)
                print(name, i, k, row["wall_ns"], flush=True)
        info[name] = {
            k: {
                "median_ms": statistics.median(row["wall_ns"] for row in rows) / 1e6,
                "samples": rows,
            }
            for k, rows in samples.items()
        }
    return info


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--output", required=True, type=Path)
    opts = parser.parse_args()
    if opts.rounds < 2 or opts.rounds % 2:
        parser.error("use a positive even round count")
    with tempfile.TemporaryDirectory() as folder:
        result = run(opts, Path(folder))
    opts.output.write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
