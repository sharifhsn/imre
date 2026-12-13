#!/usr/bin/env python3
"""Exercise the compiler CLI, proof checker, native object and output as separate artifacts."""

import argparse
import ast
import hashlib
import json
import re
import subprocess
import sys
from copy import deepcopy
from pathlib import Path

from llvm_loop import prove as prove_llvm_loop
from loop_proof import prove as prove_loop
from native import locate
from optimized_loop import check_optimized
from optimized_loop import replay as replay_optimized
from prove import check_immediates, require, validate

POLYNOMIAL = """import sys

def polynomial(x: int, y: int) -> int:
    return (x - y) * (x + y)

print(polynomial(int(sys.argv[1]), int(sys.argv[2])))
"""
SUM = """def sum_squares(n: int) -> int:
    total = 0
    for i in range(n):
        total += i * i
    return total

print(sum_squares(10))
"""
BOUNDED = """total = 0
for i in range(10):
    total += i * i
print(total)
"""
VECTORS = [
    (0, 0),
    (-7, 3),
    (2**31, 0),
    (2**62 - 1, 1),
    (-(2**62), 1),
    (2**62, -(2**62)),
    (2**100 + 5, -(2**87 + 7)),
]


def checked(cmd, **options):
    return subprocess.run(
        list(map(str, cmd)), check=True, stdout=subprocess.PIPE, **options
    ).stdout


def dump(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n")


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("imre", type=Path)
    args.add_argument("runtime", type=Path)
    args.add_argument("output", type=Path)
    args.add_argument("--python", default=sys.executable)
    a = args.parse_args()
    imre, runtime, out = a.imre.resolve(), a.runtime.resolve(), a.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    checks = {}

    def build(name, text, vectors):
        src = out / (name + ".py")
        src.write_text(text)
        report = json.loads(checked([imre, "explain", src]))
        dump(out / (name + ".json"), report)
        opts = {}
        for opt in [0, 3]:
            exe = out / f"{name}-O{opt}"
            ll = exe.with_suffix(".ll")
            checked(
                [
                    imre,
                    "build",
                    src,
                    "--no-cache",
                    "--whole-program",
                    "--runtime",
                    runtime,
                    "--opt-level",
                    opt,
                    "--emit-llvm",
                    ll,
                    "-o",
                    exe,
                    "-q",
                ]
            )
            # The explain route may add attribution comments, never a different instruction.
            plain = re.sub(
                r"^  ; imre\.tir emission=\d+\n",
                "",
                report["llvm_ir"],
                flags=re.MULTILINE,
            )
            if plain != ll.read_text():
                raise RuntimeError("explain/build LLVM mismatch: " + name)
            for inputs in vectors:
                if checked([exe, *inputs]) != checked([a.python, "-I", src, *inputs]):
                    raise RuntimeError(
                        f"{name}, {inputs}, O{opt}: native output differs"
                    )
            opts[f"O{opt}"] = len(vectors)
        checks[name] = {"compared_processes": opts, "ordinary_llvm_matches_trace": True}
        return src, report

    src, r = build("polynomial", POLYNOMIAL, VECTORS)
    checks["polynomial"]["proof"] = validate(r, src, "polynomial", "fn_0")
    machine = locate(r, out / "machine", "3")
    dump(out / "machine.json", machine)
    mul = next(x for x in machine["operations"] if x["tir"]["op"] == "multiply")
    if not any("imul" in ins["asm"] for ins in mul["instructions"]):
        raise RuntimeError("missing x86 multiply attribution")
    checks["polynomial"]["native_multiply"] = [
        ins for ins in mul["instructions"] if "imul" in ins["asm"]
    ]

    # Confirm a *coherent* wrong operand is caught even when both parsers accept
    # it and the trace and emitted code agree with one another.
    bad = deepcopy(r)
    index = next(
        i for i, e in enumerate(bad["emissions"]) if e["tir"]["op"] == "subtract"
    )
    e = bad["emissions"][index]
    old = e["llvm"]
    x, y = e["inputs"]
    e["inputs"] = [y, x]
    e["llvm"] = old.replace(f"i64 {x}, i64 {y}", f"i64 {y}, i64 {x}")
    bad["llvm_ir"] = bad["llvm_ir"].replace(old, e["llvm"])
    try:
        validate(bad, src, "polynomial", "fn_0")
    except ValueError as err:
        if str(err) != "proof obligation returned sat":
            raise
    else:
        raise RuntimeError("reversed subtraction survived validation")
    checks["mutated_subtraction"] = "counterexample exists (sat)"

    loop_src, loop = build("squares", SUM, [()])
    snapshots = {s["pass"]: s for s in loop["passes"]}
    origin = str(
        next(s["id"] for s in loop["sources"] if s["source"]["syntax"] == "i * i")
    )
    counts = [
        snapshots[k]["origin_occurrences"][origin]
        for k in ["lowering", "range specialization"]
    ]
    if counts != [1, 2]:
        raise RuntimeError("loop descendants lost their origin")
    checks["squares"]["multiply_before_after_range_specialization"] = counts
    checks["squares"]["loop_proof"] = prove_loop(loop, loop_src, "sum_squares", "fn_0")
    checks["squares"]["llvm_loop"] = prove_llvm_loop(
        loop, loop_src, "sum_squares", "fn_0", out / "smt"
    )
    checks["squares"]["optimized_loop"] = replay_optimized(
        loop["llvm_ir"], loop_src, out / "squares-opt.ll"
    )
    dump(out / "squares-loop-proof.json", checks["squares"]["llvm_loop"])
    optimized = (out / "squares-opt.ll").read_text()
    require(" = mul nsw i64 " in optimized, "O3 product mutation missing")
    try:
        check_optimized(
            re.sub(r"( = mul nsw i64 [^,\n]+, )%[\w.]+", r"\g<1>0", optimized, count=1),
            loop_src,
        )
    except ValueError as exc:
        require(
            "O3 execution differs from Python" in str(exc),
            "unexpected O3 mutation failure",
        )
        checks["mutated_optimized_multiply"] = str(exc)
    else:
        raise RuntimeError("wrong optimized multiply survived replay")
    # These are all *valid LLVM*. A validator which stops at typechecking the
    # module, or proves only the checked-IR witness, would accept all of them.
    mutations = {
        "off-by-one fast stop": ("icmp slt i64 %v44, %v45", "icmp sle i64 %v44, %v45"),
        "wrong general bigint comparison": (
            "@imre_int_compare(i64 %v76, i64 %v77) cold",
            "@imre_int_compare(i64 %v77, i64 %v76) cold",
        ),
        "wrong cursor increment": (
            "@int_add(i64 %v59, i64 %v60, i1 true)",
            "@int_add(i64 %v59, i64 5, i1 true)",
        ),
        "unsafe bounded accumulator": (
            "@int_add(i64 %v53, i64 %v56, i1 false)",
            "@int_add(i64 %v53, i64 %v56, i1 true)",
        ),
        "wrong product": (
            "@int_mul(i64 %v54, i64 %v55, i1 false)",
            "@int_add(i64 %v54, i64 %v55, i1 false)",
        ),
        "wrong return": ("ret i64 %v120", "ret i64 1"),
    }
    rejected = {}
    for name, (good, bad) in mutations.items():
        require(good in loop["llvm_ir"], "mutation no longer matches LLVM: " + name)
        mutant = {**loop, "llvm_ir": loop["llvm_ir"].replace(good, bad, 1)}
        try:
            prove_llvm_loop(mutant, loop_src, "sum_squares", "fn_0")
        except ValueError as exc:
            if not str(exc).endswith("proof obligation returned sat"):
                raise
            rejected[name] = str(exc)
        else:
            raise RuntimeError("incorrect LLVM accepted: " + name)
    checks["mutated_llvm"] = rejected
    loop_machine = locate(loop, out / "loop-machine", "3")
    dump(out / "loop-machine.json", loop_machine)
    locations = [
        ins
        for op in loop_machine["operations"]
        if str(op["origin"]) == origin
        for ins in op["instructions"]
        if "imul" in ins["asm"]
    ]
    if not locations:
        raise RuntimeError("no native multiply survived on the source loop")
    checks["squares"]["native_multiply"] = locations
    changed = deepcopy(loop)
    original = changed["checked_ir_snapshots"][0][0]["body"][1]["scope"][0][
        "arguments"
    ][0]
    original["value"] = {"integer": "9"}
    try:
        prove_loop(changed, loop_src, "sum_squares", "fn_0")
    except ValueError as err:
        if str(err) != "proof obligation returned sat":
            raise
    else:
        raise RuntimeError("incorrect loop bound survived validation")
    checks["mutated_stop"] = "counterexample exists (sat)"

    dynamic = "import sys\n" + SUM.replace(
        "sum_squares(10))", "sum_squares(int(sys.argv[1])))"
    )
    dynamic_src, dynamic_report = build(
        "dynamic_squares", dynamic, [(n,) for n in (-(2**100), -1, 0, 1, 2, 10, 257)]
    )
    checks["dynamic_squares"]["llvm_loop"] = prove_llvm_loop(
        dynamic_report, dynamic_src, "sum_squares", "fn_0"
    )
    _, fixed = build("bounded", BOUNDED, [()])
    checks["bounded"]["proof"] = check_immediates(fixed)
    bad = deepcopy(fixed)
    e = next(x for x in bad["emissions"] if x["tir"]["representation"] == "immediate")
    e["facts"]["left"]["max"] = e["tir"]["left"]["max"] = 2**62 - 1
    try:
        check_immediates(bad)
    except ValueError as err:
        if str(err) != "proof obligation returned sat":
            raise
    else:
        raise RuntimeError("invalid no-wrap interval survived validation")
    checks["mutated_interval"] = "counterexample exists (sat)"

    # Use the exact installed Python fallback definitions, including docstrings.
    import_file = Path(
        checked(
            [a.python, "-I", "-c", "import operator; print(operator.__file__)"],
            text=True,
        ).strip()
    )
    original = import_file.read_bytes()
    code = original.decode()
    names = ("add", "sub", "mul")
    fn = [
        n
        for n in ast.parse(code).body
        if isinstance(n, ast.FunctionDef) and n.name in names
    ]
    if len(fn) != len(names):
        raise RuntimeError("unexpected operator.py")
    lib = out / "ops.py"
    lib.write_text("\n\n".join(ast.get_source_segment(code, n) for n in fn) + "\n")
    driver = "import sys\nfrom ops import add, sub, mul\nx = int(sys.argv[1])\ny = int(sys.argv[2])\nprint(add(x,y), sub(x,y), mul(x,y))\n"
    # Isolated Python ignores the script directory. Add exactly this fixture directory.
    # For this import case call Python in its normal script mode.
    script = out / "operators.py"
    script.write_text(driver)
    r = json.loads(checked([imre, "explain", script]))
    dump(out / "operators.json", r)
    cases = []
    for name in names:
        source_node = next(n for n in ast.parse(lib.read_text()).body if n.name == name)
        origin = next(
            s["id"]
            for s in r["sources"]
            if s["source"]["line"] == source_node.end_lineno
            and Path(s["source"]["file"]).resolve() == lib
        )
        ids = [i for i, e in enumerate(r["emissions"]) if e["origin"] == origin]
        definitions = [
            m
            for m in re.finditer(
                r"^define internal i64 @(fn_\d+)\([^\n]*\{\n.*?^\}",
                r["llvm_ir"],
                re.MULTILINE | re.DOTALL,
            )
            if any(f"; imre.tir emission={i}\n" in m[0] for i in ids)
        ]
        if len(definitions) != 1:
            raise RuntimeError("ambiguous emitted symbol")
        cases.append(validate(r, lib, name, definitions[0][1]))
    for opt in [0, 3]:
        exe = out / f"operators-O{opt}"
        checked(
            [
                imre,
                "build",
                script,
                "--opt-level",
                opt,
                "--no-cache",
                "--whole-program",
                "--runtime",
                runtime,
                "-o",
                exe,
                "-q",
            ]
        )
        for inputs in VECTORS:
            if checked([exe, *inputs]) != checked([a.python, script, *inputs]):
                raise RuntimeError("operator fallback mismatch")
    checks["stdlib"] = {
        "file": "operator.py",
        "sha256": hashlib.sha256(original).hexdigest(),
        "functions": cases,
        "python_version": checked([a.python, "--version"], text=True).strip(),
        "process_comparisons": len(VECTORS) * 2,
    }

    invalid = out / "invalid.py"
    invalid.write_text('def f(x: int) -> int:\n    return x * x\nprint(f("wrong"))\n')
    refused = subprocess.run(
        [imre, "explain", invalid], capture_output=True, check=False
    )
    if refused.returncode == 0 or refused.stdout:
        raise RuntimeError("invalid program received a trace")
    checks["invalid_source"] = "compiler refused before producing a report"
    dump(out / "result.json", checks)
    print(out / "result.json")


if __name__ == "__main__":
    main()
