#!/usr/bin/env python3
"""Summarize wasm/bench/out into a Markdown report and results.json.

usage: report.py <out dir> <pyodide version> <cpython wasi version>
"""

import json
import statistics
import sys
from pathlib import Path

out, pyodide, cpython = Path(sys.argv[1]), sys.argv[2], sys.argv[3]
programs = ["hello", "fibers", "records"]


def sizes(name):
    rows = [line.split(" ", 3) for line in (out / name).read_text().splitlines()]
    return {Path(r[3]).name if r[3] != "TOTAL" else "TOTAL": tuple(map(int, r[:3])) for r in rows}


def start(name):
    times = json.loads((out / name).read_text())["results"][0]["times"]
    return {"median_ms": statistics.median(times) * 1e3, "min_ms": min(times) * 1e3,
            "max_ms": max(times) * 1e3, "runs": len(times)}


def kb(n):
    return f"{n / 1024:,.0f} KiB" if n < 1024 * 1024 else f"{n / 1024 / 1024:,.1f} MiB"


results = {"pyodide_version": pyodide, "cpython_wasi_version": cpython, "imre": {}, "pyodide": {}}
lines = ["| program | toolchain | raw | gzip -9 | brotli 11 | cold start median (min–max) |",
         "| --- | --- | ---: | ---: | ---: | --- |"]
py_total = sizes("pyodide.sizes")["TOTAL"]
for p in programs:
    for b in ["wasmfx", "asyncify"]:
        s = sizes(f"imre-{b}-{p}.sizes")
        raw = s[f"imre-{b}-{p}.wasm"]
        oz = s[f"imre-{b}-{p}.oz.wasm"]
        t = start(f"start-imre-{b}-{p}.json")
        results["imre"][f"{b}/{p}"] = {"release_raw": raw[0], "oz": oz, "start": t}
        lines.append(f"| {p} | Imre {b}, -Oz | {kb(oz[0])} | {kb(oz[1])} | {kb(oz[2])} | "
                     f"{t['median_ms']:.0f} ms ({t['min_ms']:.0f}–{t['max_ms']:.0f}) |")
    t = start(f"start-pyodide-{p}.json")
    results["pyodide"][p] = {"total": py_total, "start": t}
    lines.append(f"| {p} | Pyodide {pyodide} | {kb(py_total[0])} | {kb(py_total[1])} | {kb(py_total[2])} | "
                 f"{t['median_ms']:.0f} ms ({t['min_ms']:.0f}–{t['max_ms']:.0f}) |")
cp = sizes("cpython-wasi.sizes")["TOTAL"]
results["cpython_wasi"] = {"total": cp}
lines.append(f"| any | CPython {cpython} WASI (python.wasm + lib, size only) | {kb(cp[0])} | {kb(cp[1])} | {kb(cp[2])} | not run |")
lines.append("")
lines.append("Pyodide files: " + ", ".join(f"{k} {kb(v[0])}" for k, v in sizes("pyodide.sizes").items() if k != "TOTAL"))
lines.append("")
lines.append("Outputs: " + "; ".join((out / "outputs.txt").read_text().splitlines()))
(out / "results.json").write_text(json.dumps(results, indent=1))
print("\n".join(lines))
