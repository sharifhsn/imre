#!/usr/bin/env python3
"""Print source, analysis facts, compiler decisions and native evidence for one source line."""

import argparse
import hashlib
import json
from pathlib import Path


def interval(r):
    return f"{r['min']}..{r['max']}" if r is not None else "unknown"


def show(report, file, line, machine=None, loop=None):
    if "clif" in report and (machine is not None or loop is not None):
        raise ValueError("LLVM evidence cannot be attached to a Cranelift trace")
    if (
        machine
        and machine["llvm_sha256"]
        != hashlib.sha256(report["llvm_ir"].encode()).hexdigest()
    ):
        raise ValueError("native evidence belongs to a different emitted LLVM module")
    if loop is not None:
        if (
            loop["llvm_sha256"]
            != hashlib.sha256(report["llvm_ir"].encode()).hexdigest()
            or loop["source_sha256"] != hashlib.sha256(file.read_bytes()).hexdigest()
        ):
            raise ValueError(
                "loop proof belongs to a different LLVM module or source file"
            )
        yield f"LLVM loop proof: {loop['function']} → @{loop['llvm_symbol']} ({loop['solver']})"
        for block, cut in loop["cutpoints"].items():
            yield (
                f"  %{block} {cut['path']}: cursor={cut['cursor']}, stop={cut['stop']}, "
                f"step={cut['step']}, accumulator={cut['accumulator']}"
            )
        yield f"  Accumulator: {loop['source_initial']} initially; {loop['source_update']} per step."
        yield "  Continue iff i < n; next cursor i+1; return acc at exhaustion."
        yield ""
    selected = [
        s
        for s in report["sources"]
        if Path(s["source"]["file"]).resolve() == file.resolve()
        and s["source"]["line"] == line
    ]
    if not selected:
        raise ValueError("No traced integer operation on this source line.")
    for site in selected:
        origin, s = site["id"], site["source"]
        yield f"{s['file']}:{line}  [{s['bytes'][0]}..{s['bytes'][1]}]  origin {origin}"
        yield "  Python   " + s["syntax"]
        yield (
            "  ty       "
            + ", ".join(t or "unknown" for t in s["ty_scalar_queries"])
            + " (operand scalar queries)"
        )
        yield (
            "  Checked  exact int "
            + s["operation"]
            + " over "
            + ", ".join(
                "expression" if slot is None else f"local %{slot}"
                for slot in s["checked_inputs"]
            )
        )
        prev = None
        for p in report["passes"]:
            count = p["origin_occurrences"].get(str(origin), 0)
            if prev != count:
                yield f"  Pass     {p['pass']} → {count} occurrences (IR snapshot {p['snapshot']})"
            prev = count
        for i, e in enumerate(report["emissions"]):
            if e["origin"] != origin:
                continue

            yield f"  TIR {i}    {e['tir']['representation']} {e['tir']['op']}"
            yield "  Bounds   " + ", ".join(
                f"{k}={interval(e['facts'][k])}" for k in ("left", "right", "result")
            )
            if "clif" in e:
                yield f"  CLIF     {e['function']} → {e['result']}"
                for row in e["clif"].splitlines():
                    yield "           " + row.strip()
            else:
                for row in e["llvm"].splitlines():
                    yield "  LLVM     " + row.strip()
            if loop is not None:
                for record in loop["lineage"]:
                    if record["emission"] == i:
                        yield f"  CFG      @{loop['llvm_symbol']} / %{record['block']}"
            if machine is not None:
                native = machine["operations"][i]
                if native["emission"] != i or native["origin"] != origin:
                    raise ValueError("native/report origin mismatch")
                for ins in native["instructions"]:
                    yield f"  .text+0x{ins['offset']}  {ins['asm']}"
                if not native["instructions"]:
                    yield "  Native   no surviving attribution"
        yield ""


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("report", type=Path)
    p.add_argument("source", type=Path)
    p.add_argument("line", type=int)
    p.add_argument("--machine", type=Path)
    p.add_argument("--loop-proof", type=Path)
    a = p.parse_args()
    print(
        "\n".join(
            show(
                json.loads(a.report.read_text()),
                a.source,
                a.line,
                json.loads(a.machine.read_text()) if a.machine else None,
                json.loads(a.loop_proof.read_text()) if a.loop_proof else None,
            )
        )
    )
