#!/usr/bin/env python3
"""Translation validator for straight-line exact-int functions in an Imre TIR report.

Checks the original Python AST against the actual whole LLVM function AND each
source -> TIR -> helper call. The runtime integer and ownership ABI is assumed.
Run with Python - normally: python3 tools/tir/prove.py function report.json source.py func fn_0
"""

import argparse
import ast
import ctypes
import ctypes.util
import json
import re
import subprocess
from pathlib import Path

OPS = {"add": ("+", "add", 0), "subtract": ("-", "sub", 1), "multiply": ("*", "mul", 2)}
PYOPS = {ast.Add: "add", ast.Sub: "subtract", ast.Mult: "multiply"}


def require(condition, msg):
    if not condition:
        raise ValueError(msg)


def unsat(script):
    lib = ctypes.CDLL(ctypes.util.find_library("z3") or "libz3.so")

    def bind(name, result, args):
        f = getattr(lib, "Z3_" + name)
        f.restype, f.argtypes = result, args
        return f

    ptr, string = ctypes.c_void_p, ctypes.c_char_p
    cfg = bind("mk_config", ptr, [])()
    ctx = bind("mk_context", ptr, [ptr])(cfg)
    try:
        result = (
            bind("eval_smtlib2_string", string, [ptr, string])(ctx, script.encode())
            .decode()
            .strip()
        )
        require(result == "unsat", "proof obligation returned " + result)
    finally:
        bind("del_context", None, [ptr])(ctx)
        bind("del_config", None, [ptr])(cfg)


def body(llvm, name):
    pat = rf"^define internal i64 @{re.escape(name)}\(([^\n]*)\)[^\n]* \{{\n(.*?)^\}}"
    hits = re.findall(pat, llvm, re.MULTILINE | re.DOTALL)
    require(len(hits) == 1, "expected one definition for " + name)
    return hits[0]


def prove_helper(llvm, op):
    """Recognize the instructions whose integer semantics are modeled below.
    Reject a changed guard, arithmetic intrinsic, poison path or runtime opcode.
    """
    sym, name, opcode = OPS[op]
    args, actual = body(llvm, "int_" + name)
    require(args == "i64 %a, i64 %b, i1 %bounded", "helper ABI changed")
    operand = "%x" if op == "multiply" else "%a"
    decode = "%x = ashr i64 %a, 1\n" if op == "multiply" else ""
    expected = f"""entry:
%both = and i64 %a, %b
%tag = and i64 %both, 1
%small = icmp eq i64 %tag, 1
%immediate = or i1 %bounded, %small
br i1 %immediate, label %fast, label %big, !prof !1
fast:
{decode}%right = sub i64 %b, 1
%pair = call {{ i64, i1 }} @llvm.s{name}.with.overflow.i64(i64 {operand}, i64 %right)
%result = extractvalue {{ i64, i1 }} %pair, 0
%overflow = extractvalue {{ i64, i1 }} %pair, 1
%promote = select i1 %bounded, i1 false, i1 %overflow
br i1 %promote, label %big, label %done, !prof !0
done:
%exact = select i1 %overflow, i64 poison, i64 %result
%encoded = or i64 %exact, 1
ret i64 %encoded
big:
%slow = call i64 @imre_int_binary(i64 %a, i64 %b, i32 {opcode}) cold
ret i64 %slow"""
    require(
        [x.strip() for x in actual.splitlines()] == expected.splitlines(),
        "unmodeled implementation of int_" + name,
    )
    # On the immediate path enc(n)=2*n+1. For this intrinsic, raw denotes
    # the mathematical signed result before truncation. LLVM reports overflow
    # exactly when raw lies outside i64. Setting its low bit is raw | 1.
    left = "x" if operand == "%x" else "(enc x)"
    unsat(f"""(set-logic QF_NIA)
(set-option :timeout 10000)
(define-fun enc ((v Int)) Int (+ (* 2 v) 1))
(define-fun small ((v Int)) Bool (<= (- {2**62}) v {2**62 - 1}))
(declare-const x Int) (declare-const y Int)
(assert (and (small x) (small y)))
(define-fun answer () Int ({sym} x y))
(define-fun raw () Int ({sym} {left} (- (enc y) 1)))
(define-fun fits () Bool (<= (- {2**63}) raw {2**63 - 1}))
(define-fun tagged () Int (+ raw (- 1 (mod raw 2))))
(assert (or (distinct fits (small answer))
            (and fits (distinct tagged (enc answer)))))
(check-sat)""")


def py_term(expr, bindings):
    if isinstance(expr, ast.Name):
        return bindings[expr.id]
    if isinstance(expr, ast.Constant) and type(expr.value) is int:
        return numeral(expr.value)
    if isinstance(expr, ast.BinOp) and type(expr.op) in PYOPS:
        op = OPS[PYOPS[type(expr.op)]][0]
        return f"({op} {py_term(expr.left, bindings)} {py_term(expr.right, bindings)})"
    raise ValueError("unsupported Python expression: " + ast.dump(expr))


def numeral(n):
    return str(n) if n >= 0 else f"(- {abs(n)})"


def check_projection(snapshot, symbol, argnames, sites, sources, bindings):
    functions = [f for f in snapshot if f["function"] == symbol]
    require(len(functions) == 1, "missing checked function")
    f = functions[0]
    require(
        len(f["parameters"]) == len(argnames) and f["result_type"] == "Int",
        "checked ABI mismatch",
    )
    slots = dict(zip(f["parameters"], bindings.values()))
    equalities = []
    seen = set()

    def term(expr):
        require(expr["type"] == "Int", "non-integer checked expression")
        v = expr["value"]
        if "read" in v:
            return slots[v["read"]]
        if "integer" in v:
            return numeral(int(v["integer"]))
        require(
            "binary" in v and v["origin"] in sources, "unsupported checked expression"
        )
        site = sources[v["origin"]]
        span = tuple(site["bytes"])
        require(
            span in sites
            and span not in seen
            and OPS[PYOPS[type(sites[span].op)]][0] == v["binary"],
            "checked origin mismatch",
        )
        seen.add(span)
        lhs, rhs = map(term, v["operands"])
        result = f"({v['binary']} {lhs} {rhs})"
        equalities.extend(
            [
                (result, py_term(sites[span], bindings)),
                (lhs, py_term(sites[span].left, bindings)),
                (rhs, py_term(sites[span].right, bindings)),
            ]
        )
        return result

    require(
        len(f["body"]) == 1 and "return" in f["body"][0], "unsupported checked suite"
    )
    result = term(f["body"][0]["return"])
    require(seen == set(sites), "missing checked arithmetic")
    return result, equalities


def check_immediates(report):
    """Conditional proofs of selected no-wrap emissions, given their inferred input intervals."""
    llvm = report["llvm_ir"]
    subprocess.run(
        ["opt-19", "-passes=verify", "-disable-output", "-"],
        input=llvm,
        text=True,
        check=True,
    )
    proven = []
    for i, e in enumerate(report["emissions"]):
        n = e["tir"]
        if n["representation"] != "immediate":
            continue
        ranges = [n["left"], n["right"]]
        require(
            ranges == [e["facts"]["left"], e["facts"]["right"]], "TIR ranges disagreed"
        )
        require(
            all(-(2**62) <= r["min"] <= r["max"] < 2**62 for r in ranges),
            "invalid payload intervals",
        )
        lhs, rhs = e["inputs"]
        require(lhs != rhs, "validator requires distinct SSA input names")
        env = {lhs: "(+ (* 2 x) 1)", rhs: "(+ (* 2 y) 1)"}
        symbol, helper, _ = OPS[n["op"]]
        constraints = [
            f"(<= {numeral(r['min'])} {v} {numeral(r['max'])})"
            for r, v in zip(ranges, ("x", "y"))
        ]
        expected = f"({symbol} x y)"
        safe = [f"(<= (- {2**62}) {expected} {2**62 - 1})"]
        snippet = e["llvm"]
        require(
            snippet + f"  ; imre.tir emission={i}\n" in llvm,
            "emission missing in module",
        )
        for line in map(str.strip, snippet.splitlines()):
            var, sep, ins = line.partition(" = ")
            require(sep, "expected an SSA definition")
            if m := re.fullmatch(r"ashr i64 (%\w+), 1", ins):
                v = f"(div {env[m[1]]} 2)"
            elif m := re.fullmatch(r"and i64 (%\w+), 4294967295", ins):
                v = f"(mod {env[m[1]]} 4294967296)"
            elif m := re.fullmatch(r"mul nsw i64 (%\w+), (%\w+)", ins):
                v = f"(* {env[m[1]]} {env[m[2]]})"
                safe.append(f"(<= (- {2**63}) {v} {2**63 - 1})")
            elif m := re.fullmatch(r"shl nsw i64 (%\w+), 1", ins):
                v = f"(* 2 {env[m[1]]})"
                safe.append(f"(<= (- {2**63}) {v} {2**63 - 1})")
            elif m := re.fullmatch(r"or i64 (%\w+), 1", ins):
                v = f"(+ {env[m[1]]} (- 1 (mod {env[m[1]]} 2)))"
            elif ins == f"call i64 @int_{helper}(i64 {lhs}, i64 {rhs}, i1 true)":
                prove_helper(llvm, n["op"])
                v = f"(+ (* 2 {expected}) 1)"
            else:
                raise ValueError("unmodeled immediate instruction: " + ins)
            env[var] = v
        safe.append(f"(= {env[e['result']]} (+ (* 2 {expected}) 1))")
        unsat(
            "(set-logic QF_NIA)\n(set-option :timeout 10000)\n(declare-const x Int)(declare-const y Int)"
            + f"(assert (and {' '.join(constraints)}))(assert (not (and {' '.join(safe)})))(check-sat)"
        )
        proven.append(i)
    require(proven, "no immediate lowerings to prove")
    return {
        "proven_emissions": proven,
        "solver": "unsat",
        "conditional_on": "the recorded operand intervals holding at entry",
    }


def validate(report, source, function, symbol):
    require(report["schema"] == "imre.tir/1", "unexpected report version")
    llvm = report["llvm_ir"]
    subprocess.run(
        ["opt-19", "-passes=verify", "-disable-output", "-"],
        input=llvm,
        text=True,
        check=True,
    )
    raw = source.read_bytes()
    functions = [
        n
        for n in ast.parse(raw).body
        if isinstance(n, ast.FunctionDef) and n.name == function
    ]
    require(len(functions) == 1, "ambiguous or missing source function")
    f = functions[0]
    args = f.args
    stmts = f.body[1:] if ast.get_docstring(f, clean=False) is not None else f.body
    require(
        not (
            f.decorator_list
            or args.kwonlyargs
            or args.defaults
            or args.vararg
            or args.kwarg
        )
        and len(stmts) == 1
        and isinstance(stmts[0], ast.Return),
        "unsupported function form",
    )
    names = [a.arg for a in args.posonlyargs + args.args]
    bindings = {n: f"arg{i}" for i, n in enumerate(names)}
    expr = stmts[0].value
    expected = py_term(expr, bindings)
    starts = [0]
    for line in raw.splitlines(keepends=True):
        starts.append(starts[-1] + len(line))
    sites = {
        (
            starts[n.lineno - 1] + n.col_offset,
            starts[n.end_lineno - 1] + n.end_col_offset,
        ): n
        for n in ast.walk(expr)
        if isinstance(n, ast.BinOp)
    }
    require(sites, "no source arithmetic to validate")
    signature, instructions = body(llvm, symbol)
    argnames = [f"%arg{i}" for i in range(len(names))]
    require(
        signature == ", ".join("i64 " + n for n in argnames), "argument ABI mismatch"
    )
    ssa = dict(zip(argnames, bindings.values()))
    cells, seen, helpers, equalities = {}, set(), set(), []
    answer = pending = None
    label = "entry"

    def word(v):
        if v in ssa:
            return ssa[v]
        require(
            re.fullmatch(r"-?\d+", v) and int(v) % 2,
            "unknown or non-immediate operand " + v,
        )
        return numeral(int(v) // 2)

    sources = {s["id"]: s["source"] for s in report["sources"]}
    for idx in sorted({step["snapshot"] for step in report["passes"]}):
        checked, eqs = check_projection(
            report["checked_ir_snapshots"][idx],
            symbol,
            argnames,
            sites,
            sources,
            bindings,
        )
        equalities.extend(eqs)
        equalities.append((expected, checked))
    for line in map(str.strip, instructions.splitlines()):
        if label is not None:
            require(line == label + ":", "nonlinear or unexpected block " + line)
            label = None
        elif pending:
            marker = re.fullmatch(r"; imre.tir emission=(\d+)", line)
            require(marker, "LLVM arithmetic without its TIR emission")
            emission = report["emissions"][int(marker[1])]
            reg, op, lhs, rhs, original = pending
            require(
                emission["tir"] == {"op": op, "representation": "guarded_tagged"}
                and emission["inputs"] == [lhs, rhs]
                and emission["result"] == reg
                and emission["llvm"].strip() == original,
                "TIR-to-LLVM mismatch",
            )
            site = sources[emission["origin"]]
            span = tuple(site["bytes"])
            node = sites.get(span)
            require(
                Path(site["file"]).resolve() == source.resolve()
                and span not in seen
                and node
                and PYOPS[type(node.op)] == site["operation"] == op
                and raw[slice(*span)].decode("utf8") == site["syntax"],
                "source-origin mismatch",
            )
            equalities.extend(
                [
                    (ssa[reg], py_term(node, bindings)),
                    (word(lhs), py_term(node.left, bindings)),
                    (word(rhs), py_term(node.right, bindings)),
                ]
            )
            seen.add(span)
            pending = None
        elif answer is not None:
            raise ValueError("unexpected instruction after return")
        elif m := re.fullmatch(r"(%\w+) = alloca i64", line):
            cells[m[1]] = None
        elif m := re.fullmatch(r"store i64 ([\w%-]+), ptr (%\w+)", line):
            require(m[2] in cells, "write to nonlocal")
            cells[m[2]] = word(m[1])
        elif m := re.fullmatch(r"(%\w+) = load i64, ptr (%\w+)", line):
            require(cells.get(m[2]) is not None, "uninitialized read")
            ssa[m[1]] = cells[m[2]]
        elif m := re.fullmatch(
            r"(%\w+) = call i64 @int_(add|sub|mul)\(i64 ([\w%-]+), i64 ([\w%-]+), i1 false\)",
            line,
        ):
            reg, helper, lhs, rhs = m.groups()
            op = next(k for k, (_, name, _) in OPS.items() if name == helper)
            ssa[reg] = f"({OPS[op][0]} {word(lhs)} {word(rhs)})"
            pending = (reg, op, lhs, rhs, line)
            helpers.add(op)
        elif m := re.fullmatch(
            r"call void @(release|retain)_int_nonzero\(i64 ([\w%-]+)\)", line
        ):
            word(
                m[2]
            )  # Assumed runtime ABI: ownership operation preserves integer value.
        elif m := re.fullmatch(r"br label %(\w+)", line):
            label = m[1]
        elif m := re.fullmatch(r"ret i64 ([\w%-]+)", line):
            answer = word(m[1])
        else:
            raise ValueError("unmodeled LLVM instruction: " + line)
    require(
        answer is not None and not pending and seen == set(sites),
        "missing source sites or return",
    )
    for op in sorted(helpers):
        prove_helper(llvm, op)
    equalities.append((expected, answer))
    declarations = "\n".join(f"(declare-const {n} Int)" for n in bindings.values())
    query = " ".join(f"(distinct {a} {b})" for a, b in equalities)
    unsat(
        f"(set-logic QF_NIA)\n(set-option :timeout 10000)\n{declarations}\n(assert (or {query}))\n(check-sat)"
    )
    return {
        "function": function,
        "llvm_symbol": symbol,
        "source_operations": len(seen),
        "obligations": [
            f"{op}: tagged encoding and exact overflow boundary"
            for op in sorted(helpers)
        ]
        + [
            "all operand, operation and return values equal the Python AST over mathematical integers"
        ],
        "solver": "unsat",
        "assumptions": [
            "exact builtin integer inputs and valid live handles",
            "runtime integer ABI and ownership",
            "LLVM arithmetic semantics and toolchain; no machine-code equivalence theorem",
        ],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    root = parser
    modes = parser.add_subparsers(dest="mode", required=True)
    immediates = modes.add_parser("immediates")
    immediates.add_argument("report", type=Path)
    parser = modes.add_parser("function")
    parser.add_argument("report", type=Path)
    parser.add_argument("source", type=Path)
    parser.add_argument("function")
    parser.add_argument("symbol")
    a = root.parse_args()
    report = json.loads(a.report.read_text())
    result = (
        check_immediates(report)
        if a.mode == "immediates"
        else validate(report, a.source, a.function, a.symbol)
    )
    print(json.dumps(result, indent=2))
