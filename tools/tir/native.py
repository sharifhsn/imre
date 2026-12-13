#!/usr/bin/env python3
"""Attach object-file instructions to TIR emissions through LLVM debugify and DWARF.

Symbolize a byte-identical diagnostic rebuild. Never guess a match by opcode.
Requires LLVM 19, GNU binutils and an empty output directory.
"""

import argparse
import hashlib
import json
import re
import subprocess
from pathlib import Path


def run(*argv, input=None):
    return subprocess.run(
        argv, input=input, text=True, stdout=subprocess.PIPE, check=True
    ).stdout


def asm(obj):
    dump = run("objdump", "-dr", str(obj))
    return dump[dump.index("Disassembly of section") :]


def locate(report, directory, opt_level):
    directory.mkdir(parents=True, exist_ok=False)
    ll = directory / "program.ll"
    marked = directory / "locations.ll"
    obj = directory / "program.o"
    debug_obj = directory / "locations.o"
    ll.write_text(report["llvm_ir"])
    # Names are local to their enclosing LLVM function.
    if "!dbg !" in report["llvm_ir"]:
        raise ValueError("debugify attribution requires an uninstrumented input module")
    definitions = {}
    owner = None
    module_lines = report["llvm_ir"].splitlines()
    for offset, row in enumerate(module_lines):
        if m := re.match(r"define .*?@([^(]+)\(", row):
            owner = m[1]
        if m := re.fullmatch(r"\s*; imre.tir emission=(\d+)", row):
            idx = int(m[1])
            emission = report["emissions"][idx]
            snippet = emission["llvm"].splitlines()
            if not snippet or module_lines[offset - len(snippet) : offset] != snippet:
                raise ValueError(
                    "emission does not match the instructions at its marker"
                )
            for ssa in re.findall(r"^\s*(%[\w.]+) =", emission["llvm"], re.MULTILINE):
                definitions[(owner, ssa)] = idx
        if row == "}":
            owner = None
    run("opt-19", "-passes=debugify", "-S", str(ll), "-o", str(marked))
    for src, dst in [(ll, obj), (marked, debug_obj)]:
        run(
            "clang-19",
            f"-O{opt_level}",
            "-Wno-override-module",
            "-c",
            str(src),
            "-o",
            str(dst),
        )
    if asm(obj) != asm(debug_obj):
        raise ValueError(
            "diagnostic build changed code bytes or relocations; attribution refused"
        )

    # The line values are LLVM's synthetic instruction locations, NOT Python line numbers.
    ir = marked.read_text()
    lines = {
        m[1]: int(m[2])
        for m in re.finditer(r"^!(\d+) = !DILocation\(line: (\d+),", ir, re.MULTILINE)
    }
    by_line = {}
    for row in ir.splitlines():
        if m := re.match(r"define .*?@([^(]+)\(", row):
            owner = m[1]
        if m := re.match(r"^\s*(%[\w.]+) = .*?!dbg !(\d+)", row):
            idx = definitions.get((owner, m[1]))
            if idx is not None:
                by_line[lines[m[2]]] = idx
        if row == "}":
            owner = None
    dump = run("objdump", "-d", "-j", ".text", "--no-show-raw-insn", str(obj))
    instructions = [
        (m[1], m[2])
        for m in re.finditer(r"^\s*([0-9a-f]+):\s+(.+)$", dump, re.MULTILINE)
    ]
    symbols = run(
        "addr2line",
        "-j",
        ".text",
        "-aife",
        str(debug_obj),
        input="".join(f"0x{a}\n" for a, _ in instructions),
    )
    stacks = re.split(r"(?m)^0x[0-9a-f]+\n", symbols)[1:]
    if len(stacks) != len(instructions):
        raise ValueError("unexpected addr2line output")
    out = [
        {"emission": i, "origin": em["origin"], "tir": em["tir"], "instructions": []}
        for i, em in enumerate(report["emissions"])
    ]
    for (address, ins), stack in zip(instructions, stacks):
        ids = set()
        for pos in stack.splitlines()[1::2]:
            match = re.search(r":(\d+)(?: \(discriminator \d+\))?$", pos)
            if match and int(match[1]) in by_line:
                ids.add(by_line[int(match[1])])
        for i in sorted(ids):
            out[i]["instructions"].append({"offset": address, "asm": ins})
    return {
        "llvm_sha256": hashlib.sha256(report["llvm_ir"].encode()).hexdigest(),
        "object_sha256": hashlib.sha256(obj.read_bytes()).hexdigest(),
        "clang": run("clang-19", "--version").splitlines()[0],
        "optimization": opt_level,
        "section": ".text",
        "equal_text_and_relocations": True,
        "method": "DWARF line and inline frames in the identical diagnostic object; an empty list means no surviving attribution",
        "operations": out,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument("output_dir", type=Path)
    parser.add_argument("--opt", choices=["0", "1", "2", "3"], default="3")
    a = parser.parse_args()
    print(
        json.dumps(
            locate(json.loads(a.report.read_text()), a.output_dir, a.opt), indent=2
        )
    )
