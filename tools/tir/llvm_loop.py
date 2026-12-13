#!/usr/bin/env python3
"""Translation validation of Imre's emitted sum_squares LLVM control flow."""

import argparse
import ast
import hashlib
import json
import re
import subprocess
from collections import Counter, defaultdict
from dataclasses import dataclass
from pathlib import Path

from loop_proof import prove as checked_loop
from loop_proof import source_contract
from prove import body, numeral, prove_helper, require, unsat

PRELUDE = """(set-logic QF_NIA)
(set-option :timeout 20000)
(declare-const n Int) (declare-const i Int) (declare-const acc Int)
(define-fun small ((x Int)) Bool (<= (- 4611686018427387904) x 4611686018427387903))
"""
GUARD = "(<= 0 n 4611686018427387902)"
END = "(ite (> n 0) n 0)"
INVARIANT = f"(<= 0 i {END})"


@dataclass(frozen=True)
class Value:
    sort: str
    term: str


def word(t):
    # Mathematical contents of a valid tagged word, including heap integers.
    return Value("word", t)


def blocks_for(llvm, symbol):
    signature, code = body(llvm, symbol)
    require(signature == "i64 %arg0", "expected one tagged integer parameter")
    blocks = {}
    label = None
    for line in code.splitlines():
        line = line.partition(";")[0].strip()
        if not line:
            continue
        if m := re.fullmatch(r"([\w.]+):", line):
            label = m[1]
            require(label not in blocks, "duplicate block")
            blocks[label] = []
        else:
            require(label is not None, "instruction before entry label")
            blocks[label].append(line)
    return blocks


def checked_controls(report, symbol):
    """Candidate cutpoint bindings from the *actual* specialized checked IR.
    Entry and backedge obligations independently verify these against LLVM."""
    step = next(p for p in report["passes"] if p["pass"] == "range specialization")
    [fn] = [
        f
        for f in report["checked_ir_snapshots"][step["snapshot"]]
        if f["function"] == symbol
    ]
    acc = fn["body"][0]["assign"]

    def find(suite, path=()):
        for stmt in suite:
            if "for" in stmt:
                yield path, stmt["controls"]
            elif "if" in stmt:
                yield from find(stmt["then"], (*path, True))
                yield from find(stmt["else"], (*path, False))
            elif "scope" in stmt:
                yield from find(stmt["scope"], path)

    loops = list(find(fn["body"]))
    require(
        len(loops) == 2 and {p for p, _ in loops} == {(False,), (True,)},
        "expected the two specialized ranges",
    )
    return f"%local{acc}", {p[0]: [f"%local{k}" for k in slots] for p, slots in loops}


def find_cutpoints(blocks, candidates):
    # A witness can hint at the slots and labels. Incorrect guesses must fail
    # either initialization, preservation, return or progress below.
    result = {}
    for fast, slots in candidates.items():
        [latch] = [
            name
            for name, ins in blocks.items()
            if any(
                re.fullmatch(r"store i64 %\w+, ptr " + slots[0], line) for line in ins
            )
            and any("call i64 @int_add(" in line for line in ins)
            and re.fullmatch(r"br label %\w+", ins[-1])
        ]
        header = blocks[latch][-1].split("%")[1]
        require(header not in result, "loops share a cutpoint")
        result[header] = (fast, slots)
    return result


class Executor:
    """Symbolically execute all acyclic paths between inductive cutpoints."""

    def __init__(self, blocks, headers, acc_slot, initial, transition):
        self.blocks = blocks
        self.headers = headers
        self.acc_slot = acc_slot
        self.initial = initial
        self.transition = transition
        self.slots = re.findall(r"(%\w+) = alloca i64", "\n".join(blocks["entry"]))
        require(len(self.slots) == len(set(self.slots)), "repeated allocation")
        self.decls = "\n".join(
            f"(declare-const other{k} Int)" for k in range(len(self.slots))
        )
        self.obligations = defaultdict(list)
        self.leaves = []

    def must(self, path, formula, name):
        self.obligations[name].append(f"(and {path} (not {formula}))")

    def run_from(self, header=None):
        memory = (
            {}
            if header is None
            else {s: word(f"other{k}") for k, s in enumerate(self.slots)}
        )
        path = "true"
        if header:
            fast, (cursor, stop, step) = self.headers[header]
            memory.update(
                {
                    cursor: word("i"),
                    stop: word("n"),
                    step: word("1"),
                    self.acc_slot: word("acc"),
                }
            )
            path = f"(and {INVARIANT} {GUARD if fast else '(not ' + GUARD + ')'})"
        self.walk(
            header,
            header or "entry",
            None,
            {"%arg0": word("n")},
            memory,
            path,
            frozenset(),
        )

    def walk(self, start, block, previous, registers, memory, path, visited):
        if previous and block in self.headers:
            fast, (cursor, stop, step) = self.headers[block]
            regime = GUARD if fast else f"(not {GUARD})"
            if start is None:
                expected_cursor, expected_acc = "0", self.initial
                boundary = "entry"
            else:
                require(start == block, "unexpected cross-loop backedge")
                expected_cursor, expected_acc = "(+ i 1)", self.transition
                boundary = "backedge"
                self.must(path, "(< i n)", "continue iff Python has a next item")
                self.must(
                    path,
                    f"(and (<= 0 (+ i 1) {END}) (< (- n (+ i 1)) (- n i)) (<= 0 (- n (+ i 1))))",
                    "invariant and strictly decreasing nonnegative rank",
                )
            terms = [
                (stop, "n"),
                (step, "1"),
                (cursor, expected_cursor),
                (self.acc_slot, expected_acc),
            ]
            self.must(
                path,
                "(and "
                + regime
                + " "
                + " ".join(f"(= {memory[s].term} {v})" for s, v in terms)
                + ")",
                f"{boundary}: {'fast' if fast else 'general'} loop state",
            )
            self.leaves.append((start or "entry", boundary, block))
            return
        require(block not in visited, "cycle outside recognized cutpoints")
        visited = visited | {block}
        regs = registers.copy()
        mem = memory.copy()

        def get(token, sort):
            if token.startswith("%"):
                val = regs[token]
            elif sort == "bool" and token in ("true", "false"):
                val = Value("bool", token)
            else:
                require(re.fullmatch(r"-?\d+", token), "unmodeled operand " + token)
                n = int(token)
                if sort == "word":
                    require(
                        n % 2 == 1 and -(2**63) <= n < 2**63,
                        "expected tagged integer literal",
                    )
                    val = word(numeral(n // 2))
                else:
                    val = Value(sort, numeral(n))
            require(val.sort == sort, f"unexpected {val.sort} value used as {sort}")
            return val.term

        def descend(target, cond=None):
            if cond == "false":
                return
            new = path if cond is None or cond == "true" else f"(and {path} {cond})"
            self.walk(start, target, block, regs, mem, new, visited)

        for line in self.blocks[block]:
            line = re.sub(r", !prof !\d+$", "", line)
            if m := re.fullmatch(r"br label %(\w+)", line):
                descend(m[1])
                return
            if m := re.fullmatch(
                r"br i1 (%\w+|true|false), label %(\w+), label %(\w+)", line
            ):
                c = get(m[1], "bool")
                descend(m[2], c)
                descend(m[3], {"true": "false", "false": "true"}.get(c, f"(not {c})"))
                return
            if m := re.fullmatch(r"ret i64 (\S+)", line):
                prop = (
                    "false"
                    if start is None
                    else f"(and (>= i n) (= {get(m[1], 'word')} acc) (= i {END}))"
                )
                self.must(
                    path, prop, "return at exhaustion with the Python accumulator"
                )
                self.leaves.append((start or "entry", "return", block))
                return
            if line == "unreachable" or line.startswith(
                "call void @imre_range_step_zero("
            ):
                self.must(path, "false", "zero-step/error path unreachable")
                return
            if m := re.fullmatch(r"store i64 ([\w%-]+), ptr (%\w+)", line):
                require(m[2] in self.slots, "nonlocal store")
                mem[m[2]] = word(get(m[1], "word"))
                continue
            if m := re.fullmatch(
                r"call void @(retain|release)_int_nonzero\(i64 ([\w%-]+)\)", line
            ):
                get(m[2], "word")
                continue
            reg, sep, op = line.partition(" = ")
            require(sep and reg.startswith("%"), "unmodeled instruction: " + line)
            if op == "alloca i64":
                require(block == "entry" and reg in self.slots, "non-entry allocation")
                continue
            if m := re.fullmatch(r"load i64, ptr (%\w+)", op):
                require(m[1] in mem, "uninitialized load: " + op)
                val = mem[m[1]]
            elif op == "load atomic i8, ptr @imre_signal_tripped monotonic, align 1":
                val = Value("i8", "0")  # Explicit no-asynchronous-signal assumption.
            elif m := re.fullmatch(r"and i64 (\S+), (\S+)", op):
                val = Value(
                    "lowbit",
                    f"(and (small {get(m[1], 'word')}) (small {get(m[2], 'word')}))",
                )
            elif m := re.fullmatch(r"trunc i64 (%\w+) to i1", op):
                val = Value("bool", get(m[1], "lowbit"))
            elif m := re.fullmatch(
                r"icmp (slt|sgt|sle|sge|eq|ne) (i64|i32|i8) (\S+), (\S+)", op
            ):
                sort = "word" if m[2] == "i64" else m[2]
                a, b = get(m[3], sort), get(m[4], sort)
                if sort == "word":
                    self.must(
                        path,
                        f"(and (small {a}) (small {b}))",
                        "raw word comparisons use two immediates",
                    )
                pred = {
                    "slt": "<",
                    "sgt": ">",
                    "sle": "<=",
                    "sge": ">=",
                    "eq": "=",
                    "ne": "distinct",
                }[m[1]]
                boolterm = f"({pred} {a} {b})"
                if a == b:
                    boolterm = "true" if m[1] in ("sle", "sge", "eq") else "false"
                val = Value("bool", boolterm)
            elif m := re.fullmatch(
                r"call i32 @imre_int_compare\(i64 (\S+), i64 ([\w%-]+)\) cold", op
            ):
                a, b = get(m[1], "word"), get(m[2], "word")
                val = Value("i32", f"(ite (< {a} {b}) (- 1) (ite (= {a} {b}) 0 1))")
            elif m := re.fullmatch(
                r"phi i1 (\[ [\w%]+, %\w+ \](?:, \[ [\w%]+, %\w+ \])*)", op
            ):
                [v] = [
                    v
                    for v, p in re.findall(r"\[ ([\w%]+), %(\w+) \]", m[1])
                    if p == previous
                ]
                val = Value("bool", get(v, "bool"))
            elif m := re.fullmatch(r"select i1 (\S+), i1 (\S+), i1 (\S+)", op):
                c, a, b = (get(t, "bool") for t in m.groups())
                val = Value("bool", f"(ite {c} {a} {b})")
            elif m := re.fullmatch(
                r"call i64 @int_(add|mul)\(i64 (\S+), i64 (\S+), i1 (true|false)\)", op
            ):
                a, b = get(m[2], "word"), get(m[3], "word")
                v = f"({'+' if m[1] == 'add' else '*'} {a} {b})"
                if m[4] == "true":
                    self.must(
                        path,
                        f"(and (small {a}) (small {b}) (small {v}))",
                        "bounded arithmetic cannot overflow or consume a heap value",
                    )
                val = word(v)
            elif op in (
                "call i1 @imre_typed_interrupt()",
                "call i32 @imre_error_pending()",
            ):
                self.must(path, "false", "runtime exception path unreachable")
                return
            else:
                raise ValueError("unmodeled reachable LLVM operation: " + op)
            regs[reg] = val
        raise ValueError("unterminated block " + block)


def check_lineage(report, source, symbol, name, blocks, headers):
    """Check each arithmetic marker in the actual function against its source and TIR."""
    raw = source.read_bytes()
    [fn] = [
        n
        for n in ast.parse(raw).body
        if isinstance(n, ast.FunctionDef) and n.name == name
    ]
    offsets = [0]
    for line in raw.splitlines(keepends=True):
        offsets.append(offsets[-1] + len(line))
    sites = {}
    for node in ast.walk(fn):
        if isinstance(node, (ast.BinOp, ast.AugAssign)):
            span = (
                offsets[node.lineno - 1] + node.col_offset,
                offsets[node.end_lineno - 1] + node.end_col_offset,
            )
            sites[span] = node
    src = {s["id"]: s["source"] for s in report["sources"]}
    _, body_text = body(report["llvm_ir"], symbol)
    rows = body_text.splitlines()
    block = None
    reachable = {}
    for header in headers:
        region = set()
        pending = [header]
        while pending:
            current = pending.pop()
            if current in region:
                continue
            region.add(current)
            pending.extend(
                n
                for n in re.findall(r"label %(\w+)", blocks[current][-1])
                if n not in headers
            )
        reachable[header] = region
    found = set()
    out = []
    for pos, row in enumerate(rows):
        if row.endswith(":"):
            block = row[:-1]
        mark = re.fullmatch(r"  ; imre.tir emission=(\d+)", row)
        if not mark:
            continue
        idx = int(mark[1])
        e = report["emissions"][idx]
        site = src[e["origin"]]
        span = tuple(site["bytes"])
        node = sites[span]
        helper, operation = {ast.Add: ("add", "add"), ast.Mult: ("mul", "multiply")}[
            type(node.op)
        ]
        left, right = e["inputs"]
        ins = f"  {e['result']} = call i64 @int_{helper}(i64 {left}, i64 {right}, i1 false)"
        require(
            rows[pos - 1] == ins
            and e["llvm"] == ins + "\n"
            and e["tir"] == {"op": operation, "representation": "guarded_tagged"}
            and site["operation"] == operation
            and raw[slice(*span)].decode() == site["syntax"]
            and Path(site["file"]).resolve() == source.resolve(),
            "source / TIR / LLVM marker disagrees",
        )
        [header] = [h for h, region in reachable.items() if block in region]
        require((span, header) not in found, "duplicate operation in a loop clone")
        found.add((span, header))
        out.append(
            {
                "origin": e["origin"],
                "source": site["syntax"],
                "emission": idx,
                "block": block,
                "instruction": ins.strip(),
                "header": header,
            }
        )
    require(
        found == {(span, h) for span in sites for h in headers},
        "incomplete reduction provenance",
    )
    return out


def prove(report, source, name, symbol, certificate_dir=None):
    llvm = report["llvm_ir"]
    subprocess.run(
        ["opt-19", "-passes=verify", "-disable-output", "-"],
        input=llvm,
        text=True,
        check=True,
    )
    earlier = checked_loop(report, source, name, symbol)
    initial, transition = source_contract(source, name)
    for op in ("add", "multiply"):
        prove_helper(llvm, op)
    blocks = blocks_for(llvm, symbol)
    acc, candidates = checked_controls(report, symbol)
    headers = find_cutpoints(blocks, candidates)
    exe = Executor(blocks, headers, acc, initial, transition)
    # The immutable incoming argument is the one SSA value available across cutpoints.
    # Seed it at every symbolic start; all other registers must be defined on the path.
    for start in [None, *headers]:
        exe.run_from(start)
    if certificate_dir is not None:
        certificate_dir.mkdir(parents=True, exist_ok=False)
    for index, (k, obligations) in enumerate(exe.obligations.items()):
        query = (
            PRELUDE
            + exe.decls
            + "\n(assert (or "
            + " ".join(obligations)
            + "))(check-sat)"
        )
        if certificate_dir is not None:
            (certificate_dir / f"{index:02}.smt2").write_text(
                "; " + k + "\n" + query + "\n"
            )
        try:
            unsat(query)
        except ValueError as exc:
            raise ValueError(f"{k}: {exc}") from exc
    return {
        "function": name,
        "llvm_symbol": symbol,
        "llvm_sha256": hashlib.sha256(llvm.encode()).hexdigest(),
        "source_sha256": hashlib.sha256(source.read_bytes()).hexdigest(),
        "checked_ir": earlier["checked_ir_snapshots"],
        "cutpoints": {
            block: {
                "path": "fast" if fast else "general",
                "cursor": slots[0],
                "stop": slots[1],
                "step": slots[2],
                "accumulator": acc,
            }
            for block, (fast, slots) in headers.items()
        },
        "lineage": check_lineage(report, source, symbol, name, blocks, headers),
        "source_initial": initial,
        "source_update": transition,
        "solver": "unsat",
        "obligations": {k: len(v) for k, v in exe.obligations.items()},
        "blocks": len(blocks),
        "path_groups": [
            {"from": a, "boundary": b, "to": c, "syntactic_paths": count}
            for (a, b, c), count in sorted(Counter(exe.leaves).items())
        ],
        "claim": "For each exact integer n, the emitted LLVM function returns the Python range reduction on normal execution; its loop rank reaches zero.",
        "assumptions": [
            "canonical tagged integers and the runtime ABI (bigint arithmetic, comparison, allocation and ownership)",
            "builtin range, no asynchronous signals or resource failure",
            "LLVM instruction semantics; the machine-code map is attribution",
        ],
    }


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("report", type=Path)
    ap.add_argument("source", type=Path)
    ap.add_argument("function")
    ap.add_argument("symbol")
    ap.add_argument("--smt-dir", type=Path)
    ap.add_argument(
        "--optimized-llvm",
        type=Path,
        help="also replay optimized main for the literal n=10 example",
    )
    a = ap.parse_args()
    report = json.loads(a.report.read_text())
    proof = prove(report, a.source, a.function, a.symbol, a.smt_dir)
    if a.optimized_llvm:
        from optimized_loop import replay

        proof["optimized_example"] = replay(
            report["llvm_ir"], a.source, a.optimized_llvm
        )
    print(json.dumps(proof, indent=2))
