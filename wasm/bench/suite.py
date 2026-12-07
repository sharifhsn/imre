#!/usr/bin/env python3
"""Compile time and run time of the upstream benchmark workloads on WASM.

usage: wasm/bench/suite.py [--target wasm32-wasip1|wasm32-wasip2] [--rounds 16] [--compile-rounds 5]
                           [--cpus 2,3,8,9] [--output FILE]

Run from a shell that has sourced wasm/env.sh, with the release compiler and
the release runtime built for the target (wasm/hello.sh builds both).

Compile time: `imre build --no-cache` to a core module, plus merging the
stack-switching fiber backend and, for wasm32-wasip2, wrapping the result as a
WASI 0.2 component: source to a runnable .wasm. The native
(LLVM) build of the same source is timed alongside it with the same pinning.

Timing uses hyperfine (-N, pinned with taskset, warm-ups, JSON exports kept
next to the output as <output>-hyperfine/). Run time: each workload runs as a
prebuilt program, every engine in one hyperfine call after one checked run. WASM runs under `wasmtime run` from a module precompiled with
`wasmtime compile` (wasmtime's ahead-of-time form of a deployed module), so
process start, runtime start and instantiation are included. Every run's
output is checked against the CPython oracle. Reported: mean of the fastest
half of the rounds, as in the .NET suite.
"""

import argparse
import base64
import json
import os
import shlex
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
EX = REPO / "examples"
sys.path.insert(0, str(REPO / "benchmarks"))
import base45_benchmark  # noqa: E402
import base45_validate  # noqa: E402
import inventory_benchmark  # noqa: E402
import inventory_validate  # noqa: E402
import luhn_benchmark  # noqa: E402
import luhn_validate  # noqa: E402
import telemetry_benchmark as telemetry  # noqa: E402

ENV = os.environ
TARGET = Path(ENV.get("CARGO_TARGET_DIR", REPO / "target")).resolve()
IMRE = TARGET / "release/imre"
WASI_TARGET = "wasm32-wasip1"
PROFILE = "release"
WASM_TOOLS = ENV.get("WASM_TOOLS", "wasm-tools")
WASI_SDK, WASMTIME, BINARYEN = ENV["WASI_SDK"], ENV["WASMTIME"], ENV["BINARYEN"]
WASM_FEATURES = ["-W", "stack-switching=y,function-references=y,exceptions=y,gc=y,multi-memory=y"]
STRIP = False
BINARYEN_FEATURES = ("--enable-stack-switching --enable-reference-types --enable-gc --enable-multimemory "
                     "--enable-exception-handling --enable-bulk-memory --enable-sign-ext --enable-mutable-globals "
                     "--enable-nontrapping-float-to-int --enable-multivalue --enable-tail-call --enable-extended-const").split()

SOURCES = {
    "luhn": (EX / "luhn_checksum/driver.py", False),
    "base45": (EX / "base45_codec/driver.py", False),
    "route_planner": (EX / "route_planner.py", False),
    "inventory": (EX / "inventory_reconciliation/__main__.py", True),
    "telemetry": (EX / "telemetry_comparison/__main__.py", True),
}


def build_native(src, module_root, out):
    cmd = [str(IMRE), "build", str(src), "--no-cache", "--allocator", "system", "-q", "-o", str(out)]
    return [cmd + (["--module-root", str(EX)] if module_root else [])]


def build_wasm(src, module_root, out, fiber):
    main = out.with_suffix(".main.wasm")
    cmd = [str(IMRE), "build", str(src), "--no-cache", "-q", "-o", str(main), "--target", WASI_TARGET,
           "--clang", f"{WASI_SDK}/bin/clang", "--runtime", str(TARGET / WASI_TARGET / PROFILE / "libimre_runtime.a"),
           "-C", f"link-arg=--sysroot={WASI_SDK}/share/wasi-sysroot",
           "-C", "link-arg=-lwasi-emulated-signal", "-C", "link-arg=-lwasi-emulated-process-clocks",
           "-C", "link-arg=-lwasi-emulated-getpid", "-C", "link-arg=-lwasi-emulated-mman"]
    if STRIP:
        cmd += ["-C", "link-arg=-Wl,--strip-debug"]
    if module_root:
        cmd += ["--module-root", str(EX)]
    merge = [f"{BINARYEN}/wasm-merge", *BINARYEN_FEATURES, str(main), "imre_main", str(fiber), "imre_fiber", "-o", str(out)]
    if WASI_TARGET == "wasm32-wasip1":
        return [cmd, merge]
    return [cmd, merge, [WASM_TOOLS, "component", "new", str(out), "-o", str(out), "--skip-validation"]]


def timed(steps, cpus, cwd):
    t0 = time.perf_counter()
    for cmd in steps:
        proc = subprocess.run(["taskset", "-c", cpus, *cmd], cwd=cwd, capture_output=True)
        if proc.returncode:
            raise RuntimeError((proc.stdout + proc.stderr).decode(errors="replace")[-3000:])
    return (time.perf_counter() - t0) * 1000


HYPERFINE = os.environ.get("HYPERFINE", "/usr/bin/hyperfine")


def hyperfine(commands, cpus, cwd, json_path, runs, warmup, stdin_file=None, prepare=None):
    """Time `commands` ({label: argv}) with one pinned `hyperfine -N` call.

    Returns {label: [seconds...]}; the JSON export is kept at json_path."""
    cmd = [HYPERFINE, "-N", "--style", "none", "--warmup", str(warmup), "--runs", str(runs),
           "--export-json", str(json_path)]
    if stdin_file is not None:
        cmd += ["--input", str(stdin_file)]
    if prepare is not None:
        cmd += ["--prepare", prepare]
    for label, argv in commands.items():
        cmd += ["--command-name", label, shlex.join(["taskset", "-c", cpus, *argv])]
    subprocess.run(cmd, cwd=cwd, check=True, capture_output=True)
    data = json.loads(Path(json_path).read_text())
    return {r["command"]: [t * 1000 for t in r["times"]] for r in data["results"]}


def fast_half(values):
    v = sorted(values)
    return statistics.mean(v[: max(1, len(v) // 2)])


def summarize(values):
    return {"fast_half_ms": fast_half(values), "median_ms": statistics.median(values),
            "min_ms": min(values), "max_ms": max(values), "samples_ms": [round(x, 3) for x in values]}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--target", default="wasm32-wasip1", choices=["wasm32-wasip1", "wasm32-wasip2"])
    ap.add_argument("--profile", default="release", help="Cargo profile the runtime was built with")
    ap.add_argument("--rounds", type=int, default=16)
    ap.add_argument("--compile-rounds", type=int, default=5)
    ap.add_argument("--cpus", default="2,3,8,9")
    ap.add_argument("--work", default=str(REPO / "target/wasm-suite"))
    ap.add_argument("--output", default=str(REPO / "wasm/bench/out/suite.json"))
    ap.add_argument("--strip-debug", action="store_true", help="link without DWARF, as a shipped module is")
    ap.add_argument("--no-native", action="store_true")
    args = ap.parse_args()
    global STRIP, WASI_TARGET, PROFILE
    STRIP, WASI_TARGET, PROFILE = args.strip_debug, args.target, args.profile
    work = Path(args.work).resolve()
    shutil.rmtree(work, ignore_errors=True)
    (work / "bin").mkdir(parents=True)
    fiber = work / "bin/imre_fiber_ss.wasm"
    subprocess.run([f"{BINARYEN}/wasm-as", *BINARYEN_FEATURES, str(REPO / "wasm/fiber/wasmfx/imre_fiber.wat"),
                    "-o", str(fiber)], check=True)
    result = {"compile": {}, "run": {}, "errors": {}, "cpus": args.cpus, "rounds": args.rounds,
              "wasmtime": subprocess.check_output([WASMTIME, "--version"], text=True).strip(), "strip_debug": args.strip_debug,
              "target": args.target, "profile": args.profile}

    # Compile time, source to runnable program: each engine's steps run as
    # one script under hyperfine (warm-up 1), after one checked build.
    bins = {}
    (work / "hyperfine").mkdir(exist_ok=True)
    for name, (src, module_root) in SOURCES.items():
        row = {}
        for engine in (("wasm",) if args.no_native else ("native", "wasm")):
            final = work / "bin" / (f"{name}-{engine}" + (".wasm" if engine == "wasm" else ""))
            steps = build_native(src, module_root, final) if engine == "native" else build_wasm(src, module_root, final, fiber)
            script = work / "bin" / f"build-{name}-{engine}.sh"
            script.write_text("set -e\n" + "\n".join(shlex.join(step) for step in steps) + "\n")
            try:
                timed(steps, args.cpus, work)  # checked build; errors surface here
                times = hyperfine({engine: ["bash", str(script)]}, args.cpus, work,
                                  work / "hyperfine" / f"compile-{name}-{engine}.json",
                                  args.compile_rounds, 1)
                row[engine] = summarize(times[engine])
                bins[(name, engine)] = final
                print(f"compile {name:14s} {engine:6s} median {row[engine]['median_ms']:8.1f} ms", flush=True)
            except (RuntimeError, subprocess.CalledProcessError) as error:
                result["errors"][f"compile {name} {engine}"] = str(error)
                print(f"compile {name:14s} {engine:6s} FAILED", flush=True)
        result["compile"][name] = row

    # Precompile each module, as a deployed WASI program would be.
    cwasm = {}
    for name in SOURCES:
        if (name, "wasm") in bins:
            target = work / "bin" / f"{name}.cwasm"
            subprocess.run([WASMTIME, "compile", *WASM_FEATURES, str(bins[(name, "wasm")]), "-o", str(target)], check=True)
            cwasm[name] = target

    def engines(name, directory):
        cmds = {}
        if (name, "native") in bins:
            cmds["native"] = [str(bins[(name, "native")])]
        if name in cwasm:
            cmds["wasm"] = [WASMTIME, "run", "--allow-precompiled", *WASM_FEATURES,
                            "--dir", f"{directory}::{directory}", "--dir", f"{directory}::.", str(cwasm[name])]
        return cmds

    # Workloads that write a file get `prepare` to delete it before each timed run.
    # Truncating the previous run's output instead makes ext4 (auto_da_alloc) flush
    # it on close: base45 alternated between 8 and 80 ms per run that way.
    def measure(key, name, directory, arguments, expected_stdout, check_file=None, stdin=b"", prepare=None):
        cmds = engines(name, directory)
        failed = {}
        # One checked run per engine: output must match CPython before timing.
        for engine, argv in cmds.items():
            proc = subprocess.run(["taskset", "-c", args.cpus, *argv, *arguments], cwd=directory,
                                  input=stdin, capture_output=True)
            if not (proc.returncode == 0 and proc.stdout == expected_stdout and (check_file is None or check_file())):
                failed[engine] = (f"exit {proc.returncode}; stdout {'matches' if proc.stdout == expected_stdout else 'differs'}; "
                                  + proc.stderr.decode(errors="replace")[-1500:])
        timed_cmds = {e: [*argv, *arguments] for e, argv in cmds.items() if e not in failed}
        result["run"][key] = {}
        if timed_cmds:
            stdin_file = None
            if stdin:
                stdin_file = Path(directory) / ".stdin"
                stdin_file.write_bytes(stdin)
            times = hyperfine(timed_cmds, args.cpus, directory, work / "hyperfine" / f"run-{key}.json",
                              args.rounds, 2, stdin_file, prepare)
            result["run"][key] = {e: summarize(t) for e, t in times.items()}
        for engine, why in failed.items():
            result["errors"][f"run {key} {engine}"] = why
        line = " | ".join(f"{e} median {v['median_ms']:7.2f} ms" for e, v in result["run"][key].items())
        print(f"run     {key:18s} {line}{'  FAILED: ' + ', '.join(failed) if failed else ''}", flush=True)

    tmp = Path(tempfile.mkdtemp(dir=work, prefix="inputs-"))

    # Luhn, 65,536 x 16 digits.
    luhn, _ = luhn_validate.load_upstream()
    (w,) = luhn_benchmark.workloads(luhn, [16], 2**20, ["checksum"])
    payload = base64.b64decode(w["input_base64"])
    exp = luhn_validate.oracle(luhn, w["operation"], payload, w["repetitions"])
    d = tmp / "luhn"; d.mkdir()
    (d / "input.bin").write_bytes(payload)
    measure("luhn", "luhn", d, [w["operation"], str(d / "input.bin"), str(d / "report.txt"), str(w["repetitions"])],
            exp["stdout"].encode(), lambda: (d / "report.txt").read_bytes() == exp["output"],
            prepare=f"rm -f {d / 'report.txt'}")

    # Route planner, 80x80 grid, 4 routes.
    d = tmp / "rp"; d.mkdir()
    rp_in = b"80\n4\n12345\n"
    rp_ref = subprocess.run([sys.executable, "-B", "-s", str(EX / "route_planner.py")], input=rp_in,
                            capture_output=True, check=True).stdout
    measure("route_planner", "route_planner", d, [], rp_ref, stdin=rp_in)

    # Base45, decode-bytes 64 x 16 KiB.
    codec, _ = base45_validate.load_upstream_tests()
    w = next(x for x in base45_benchmark.workloads(codec, 2**20, ["decode-bytes"]) if x["raw_bytes"] == 16_384)
    payload = base64.b64decode(w["input_base64"])
    exp45 = base45_validate.oracle(codec, w["operation"], payload, w["repetitions"])
    d45 = tmp / "b45"; d45.mkdir()
    (d45 / "input.bin").write_bytes(payload)
    measure("base45", "base45", d45, [w["operation"], str(d45 / "input.bin"), str(d45 / "out.bin"), str(w["repetitions"])],
            exp45["stdout"].encode(), lambda: (d45 / "out.bin").read_bytes() == exp45["output"],
            prepare=f"rm -f {d45 / 'out.bin'}")

    # Inventory, dense-16384 and sparse-16384.
    for shape in ("dense", "sparse"):
        case = next(c for c in inventory_benchmark.corpus() if c.label == f"{shape}-16384")
        di = tmp / f"inv-{shape}"; di.mkdir()
        inventory_validate.materialize(case, di)
        iexp = inventory_validate.oracle(case)
        measure(f"inventory_{shape}", "inventory", di, list(case.arguments), iexp["stdout"].encode(),
                lambda di=di, iexp=iexp: (di / "report.txt").read_bytes() == iexp["files"]["report.txt"],
                prepare=f"rm -f {di / 'report.txt'}")

    # Telemetry, the sample report and the upstream mixed report.
    v = telemetry.validator
    (trace,) = telemetry.workloads([4096], 1_000_000, ["report-mixed"])
    sample_dir = EX / "telemetry_comparison/sample"
    read = lambda n: [tuple(map(int, row.split())) for row in (sample_dir / f"{n}.txt").read_text().splitlines()[1:]]
    for key, value in (("telemetry_sample", v.case("sample", read("reference"), read("observed"), "report", 3, 1)),
                       ("telemetry_mixed", v.case_from_record(trace["case"]))):
        dt_ = tmp / key; dt_.mkdir()
        v.materialize(value, dt_)
        texp = v.oracle(value)
        measure(key, "telemetry", dt_, list(value.arguments), texp["stdout"].encode(),
                lambda dt_=dt_, texp=texp: (dt_ / "report.txt").read_bytes() == texp["files"]["report.txt"],
                prepare=f"rm -f {dt_ / 'report.txt'}")

    out = Path(args.output)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(result, indent=1) + "\n")
    kept = out.parent / (out.stem + "-hyperfine")
    shutil.rmtree(kept, ignore_errors=True)
    shutil.copytree(work / "hyperfine", kept)
    shutil.rmtree(tmp, ignore_errors=True)
    print(f"wrote {out}")


if __name__ == "__main__":
    main()
