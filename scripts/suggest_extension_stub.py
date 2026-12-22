"""Suggest positional-only .pyi signatures from a C extension. Review before use."""

import argparse
import ast
import json
import re
import subprocess
import sys
from pathlib import Path


def children(node):
    return node.get("inner", [])


def find(node, kind):
    if node.get("kind") == kind:
        yield node
    for child in children(node):
        yield from find(child, kind)


def unwrap(node):
    while node.get("kind") in {"ImplicitCastExpr", "CStyleCastExpr", "ParenExpr"}:
        node = children(node)[0]
    return node


def ref(node):
    return unwrap(node).get("referencedDecl", {}).get("name")


def literal(node):
    return unwrap(node).get("value")


def callee(node):
    node = unwrap(node)
    if node.get("kind") == "CallExpr":
        return ref(children(node)[0])


def tuple_args(body, args):
    calls = [c for c in find(body, "CallExpr") if callee(c) == "PyArg_ParseTuple"]
    if len(calls) != 1:
        return
    _, source, fmt, *outputs = children(calls[0])
    if not args or ref(source) != args or unwrap(fmt)["kind"] != "StringLiteral":
        return
    fmt = ast.literal_eval(literal(fmt)).partition(":")[0]
    if not re.fullmatch(r"(y#|k)+", fmt) or len(outputs) != len(fmt):
        return
    types = {"y#": "bytes", "k": "int"}
    return [f"arg{i}: {types[t]}" for i, t in enumerate(re.findall("y#|k", fmt))]


def text_converter(fn):
    # Two positive type checks followed by a rejection of all other inputs.
    first = next(find(fn, "ParmVarDecl"), None)
    body = children(children(fn)[-1])
    expected = ["IfStmt", "IfStmt", "CallExpr", "ReturnStmt"]
    if not first or [s["kind"] for s in body] != expected:
        return False
    if callee(body[2]) != "imre_py_err_format" or literal(children(body[3])[0]) != "0":
        return False
    checks = set()
    for branch in body[:2]:
        condition = children(branch)[0]
        if callee(condition) not in {"PyBytes_Check", "PyUnicode_Check"}:
            return False
        if len(children(unwrap(condition))) != 2 or len(children(branch)) != 2:
            return False
        if ref(children(unwrap(condition))[1]) != first.get("name"):
            return False
        checks.add(callee(condition))
    return checks == {"PyBytes_Check", "PyUnicode_Check"}


def rejects(stmt):
    if len(children(stmt)) != 2:
        return False
    branch = children(stmt)[1]
    if branch["kind"] == "CompoundStmt":
        branch = children(branch)[-1] if children(branch) else {}
    return branch.get("kind") == "ReturnStmt" and literal(children(branch)[0]) == "0"


def fast_args(body, args, nargs, functions):
    # Match a fixed positional count followed by local aliases of args[i].
    slots = {}
    count = None
    if not args or not nargs:
        return
    for stmt in children(body):
        if stmt["kind"] == "IfStmt":
            test = children(stmt)[0]
            if test.get("opcode") == "!=" and ref(children(test)[0]) == nargs:
                if count is not None or not rejects(stmt):
                    return
                count = literal(children(test)[1])
        if stmt.get("opcode") == "=":
            left, right = children(stmt)
            right = unwrap(right)
            if right["kind"] == "ArraySubscriptExpr" and ref(children(right)[0]) == args:
                index = literal(children(right)[1])
                if not count or not ref(left) or ref(left) in slots:
                    return
                if unwrap(children(right)[1])["kind"] != "IntegerLiteral":
                    return
                slots[ref(left)] = int(index)
    if count != str(len(slots)) or set(slots.values()) != set(range(len(slots))):
        return
    names = {}
    for stmt in children(body):
        if stmt["kind"] != "IfStmt" or not rejects(stmt):
            continue
        for test in find(children(stmt)[0], "UnaryOperator"):
            if test.get("opcode") != "!":
                continue
            call = unwrap(children(test)[0])
            fn = functions.get(callee(call))
            if not fn or len(children(call)) < 2:
                continue
            name = ref(children(call)[1])
            if name in slots and text_converter(fn):
                names[slots[name]] = name.removesuffix("_object")
    if len(names) == len(slots):
        return [f"{names[i]}: str | bytes" for i in range(len(slots))]


def signature(fn, flags, functions):
    params = [p.get("name") for p in children(fn) if p["kind"] == "ParmVarDecl"]
    body = children(fn)[-1]
    returns = [children(r)[0] for r in find(body, "ReturnStmt") if children(r)]
    results = {callee(r) for r in returns if literal(r) != "0"}
    if not results or not results <= {
        "imre_py_long_from_long",
        "imre_py_long_from_unsigned_long",
        "imre_py_long_from_unsigned_long_long",
    }:
        return
    # METH_VARARGS and METH_FASTCALL after preprocessing Python.h.
    if flags == "1" and len(params) == 2:
        return tuple_args(body, params[1])
    if flags == "128" and len(params) == 3:
        return fast_args(body, params[1], params[2], functions)


def suggest(root):
    functions = {
        f["name"]: f
        for f in children(root)
        if f.get("kind") == "FunctionDecl"
        and children(f)
        and children(f)[-1]["kind"] == "CompoundStmt"
    }
    tables = [
        v for v in children(root)
        if v.get("kind") == "VarDecl"
        and v["type"]["qualType"].startswith("PyMethodDef[")
        and children(v)
    ]
    if len(tables) != 1:
        raise SystemExit("Expected one PyMethodDef table")
    for row in children(children(tables[0])[-1]):
        if row["kind"] != "InitListExpr" or len(children(row)) < 3:
            raise SystemExit("Unsupported method table entry")
        key, target, flags = children(row)[:3]
        if literal(key) == "0":
            break
        if unwrap(key)["kind"] != "StringLiteral":
            raise SystemExit("Expected a literal method name")
        name = ast.literal_eval(literal(key))
        if not isinstance(name, str) or not name.isascii() or not name.isidentifier():
            raise SystemExit("Expected a Python identifier")
        fn = functions.get(ref(target))
        args = signature(fn, literal(flags), functions) if fn else None
        if not args:
            raise SystemExit(f"Cannot infer {name}. Supply a handwritten stub.")
        yield f"def {name}({', '.join(args)}, /) -> int: ..."


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("-I", dest="includes", action="append", default=[], metavar="DIR")
    options = parser.parse_args()
    sdk = Path(__file__).resolve().parents[1] / "crates/imre-runtime/include"
    includes = [f"-I{path}" for path in [*options.includes, sdk]]
    cmd = [
        options.clang, "-std=c11", *includes, "-Xclang", "-ast-dump=json",
        "-fsyntax-only", str(options.source.resolve()),
    ]
    try:
        output = subprocess.check_output(cmd)
    except (OSError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
    lines = list(suggest(json.loads(output)))
    if not lines:
        sys.exit("No methods found")
    stub = "\n".join(lines)
    try:
        compile(stub, "<stub>", "exec")
    except SyntaxError:
        sys.exit("Invalid Python signature")
    print(stub)


if __name__ == "__main__":
    main()
