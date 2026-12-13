#!/usr/bin/env python3
"""Validate an integer reduction over builtin range(n), through the checked IR passes.

Under the specified semantics of Imre's checked For, compare the initial state,
iteration domain, accumulator transition and returned slot on every guard path.
The theorem ends before the backend's implementation of For.
"""

import argparse
import ast
import json
from pathlib import Path

from prove import OPS, PYOPS, numeral, py_term, require, unsat


def source_contract(source, name):
    defs = [
        n
        for n in ast.parse(source.read_bytes()).body
        if isinstance(n, ast.FunctionDef) and n.name == name
    ]
    require(len(defs) == 1, "expected one source function")
    f = defs[0]
    args = f.args
    require(
        len(args.args) == 1
        and not (
            args.posonlyargs
            or args.kwonlyargs
            or args.defaults
            or args.vararg
            or args.kwarg
            or f.decorator_list
        )
        and len(f.body) == 3,
        "expected a one-argument reduction",
    )
    init, loop, ret = f.body
    require(
        isinstance(init, ast.Assign)
        and len(init.targets) == 1
        and isinstance(init.targets[0], ast.Name)
        and isinstance(init.value, ast.Constant)
        and type(init.value.value) is int,
        "expected an integer accumulator initializer",
    )
    require(
        isinstance(loop, ast.For)
        and isinstance(loop.target, ast.Name)
        and not loop.orelse
        and len(loop.body) == 1,
        "expected one for loop",
    )
    stop = args.args[0].arg
    require(
        isinstance(loop.iter, ast.Call)
        and isinstance(loop.iter.func, ast.Name)
        and loop.iter.func.id == "range"
        and len(loop.iter.args) == 1
        and not loop.iter.keywords
        and isinstance(loop.iter.args[0], ast.Name)
        and loop.iter.args[0].id == stop,
        "expected builtin range of the parameter",
    )
    accumulator = init.targets[0].id
    target = loop.target.id
    require(
        len({stop, accumulator, target, "range"}) == 4, "overlapping source bindings"
    )
    update = loop.body[0]
    require(
        isinstance(update, ast.AugAssign)
        and isinstance(update.target, ast.Name)
        and update.target.id == accumulator
        and type(update.op) in PYOPS
        and isinstance(ret, ast.Return)
        and isinstance(ret.value, ast.Name)
        and ret.value.id == accumulator,
        "unsupported accumulator update or return",
    )
    rhs = py_term(update.value, {stop: "n", accumulator: "acc", target: "i"})
    return numeral(init.value.value), f"({OPS[PYOPS[type(update.op)]][0]} acc {rhs})"


def prove(report, source, name, symbol):
    initial, transition = source_contract(source, name)
    checks = []

    def obligation(condition, formula):
        unsat(
            "(set-logic QF_NIA)(set-option :timeout 10000)(declare-const n Int)"
            "(declare-const acc Int)(declare-const i Int)"
            + f"(assert {condition})(assert (not {formula}))(check-sat)"
        )

    def verify_snapshot(f):
        def term(e, env):
            v = e["value"]
            if "read" in v:
                return env[v["read"]]
            if "integer" in v:
                return numeral(int(v["integer"]))
            if "binary" in v and v["binary"] in ["+", "-", "*"]:
                a, b = (term(x, env) for x in v["operands"])
                return f"({v['binary']} {a} {b})"
            if (
                "compare" in v
                and all(op == "LtE" for op in v["compare"])
                and len(v["operands"]) == len(v["compare"]) + 1
            ):
                return "(<= " + " ".join(term(x, env) for x in v["operands"]) + ")"
            if "scope" in v and not v["scope"]:
                result = term(v["value"], env)
                for slot in v["clear"]:
                    require(slot not in live, "operand cleanup touches live slot")
                    env.pop(slot, None)
                return result
            raise ValueError("unmodeled checked operand")

        init, regions, ret = f["body"]
        [arg] = f["parameters"]
        acc = init["assign"]
        require(
            acc != arg
            and f["result_type"] == "Int"
            and f["locals"][arg] == f["locals"][acc] == "Int",
            "bad function slots",
        )
        live = {arg, acc}
        env = {arg: "n"}
        obligation("true", f"(= {term(init['value'], env)} {initial})")
        env[acc] = initial
        require(
            ret == {"return": {"type": "Int", "value": {"read": acc}}},
            "unexpected return",
        )

        def cases(suite, env, condition, cleanup):
            """Every admitted path contains exactly one loop with identical visible state."""
            require(suite, "empty loop region")
            for stmt in suite[:-1]:
                require(
                    "assign" in stmt and stmt["assign"] not in live,
                    "unexpected pre-loop side effect",
                )
                env[stmt["assign"]] = term(stmt["value"], env)
            s = suite[-1]
            if "scope" in s:
                require(
                    not live.intersection(s["clear"]),
                    "scope cleanup touches live state",
                )
                return cases(s["scope"], env, condition, cleanup | set(s["clear"]))
            if "if" in s:
                guard = term(s["if"], env)
                yes = cases(s["then"], dict(env), f"(and {condition} {guard})", cleanup)
                no = cases(
                    s["else"], dict(env), f"(and {condition} (not {guard}))", cleanup
                )
                return yes + no
            controls = s["controls"]
            target = s["for"]
            require(
                not s["else"]
                and len(s["arguments"]) == 1
                and len(s["body"]) == 1
                and len(controls) == 3
                and len({target, *controls, arg, acc}) == 6
                and target not in cleanup
                and all(f["locals"][v] == "Int" for v in [target, *controls]),
                "unsupported loop shape",
            )
            bound = term(s["arguments"][0], env)
            env[target] = "i"
            env[acc] = "acc"
            for private in controls:
                env.pop(private, None)
            require(s["body"][0].get("assign") == acc, "loop writes another slot")
            rhs = term(s["body"][0]["value"], env)
            # Equal stop implies the same zero-iteration case, continue condition,
            # successor domain, and exit iteration. Equal update preserves equal acc.
            obligation(condition, f"(= {bound} n)")
            obligation(f"(and {condition} (<= 0 i) (< i n))", f"(= {rhs} {transition})")
            return 1

        paths = cases([regions], env, "true", set())
        return paths

    snapshot_refs = sorted({step["snapshot"] for step in report["passes"]})
    for idx in snapshot_refs:
        [f] = [
            f for f in report["checked_ir_snapshots"][idx] if f["function"] == symbol
        ]
        checks.append({"snapshot": idx, "guard_paths": verify_snapshot(f)})
    return {
        "function": name,
        "checked_ir_snapshots": checks,
        "solver": "unsat",
        "claim": "same initial accumulator, range stop, per-iteration update and final return; induction on the iteration count",
        "assumptions": [
            "exact integers, builtin range(n), checked For and slot/cleanup semantics, normal completion",
            "does not prove LLVM loop lowering, reference counting, interruptions, or native instructions",
        ],
    }


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("report", type=Path)
    ap.add_argument("source", type=Path)
    ap.add_argument("name")
    ap.add_argument("symbol")
    a = ap.parse_args()
    print(
        json.dumps(
            prove(json.loads(a.report.read_text()), a.source, a.name, a.symbol),
            indent=2,
        )
    )
