"""Replay the optimized main CFG for the literal sum_squares(10) fixture.

This is a finite, instruction-by-instruction check of the concrete O3 entry.
llvm_loop.py supplies the universal theorem for the emitted function.
"""

import ast
import hashlib
import re
import subprocess
from itertools import chain

from loop_proof import source_contract
from prove import require

MASK = (1 << 64) - 1
STARTUP = {
    "tail call void @imre_typed_start(i32 0, ptr null)",
    "tail call void @imre_process_config_init(i32 0, i32 -1, i32 -1)",
    "tail call void @imre_record_error_init()",
    "tail call void @imre_stdio_start(i32 0, i32 -1, i32 0)",
    "tail call void @imre_warning_options_init(i32 0, ptr null)",
}


def signed(x):
    return x - (1 << 64) if x >= (1 << 63) else x


def replay(llvm, source, output):
    optimized = subprocess.check_output(
        [
            "clang-19",
            "-O3",
            "-Wno-override-module",
            "-S",
            "-emit-llvm",
            "-x",
            "ir",
            "-",
            "-o",
            "-",
        ],
        text=True,
        input=llvm,
    )
    output.write_text(optimized)
    return check_optimized(optimized, source)


def check_optimized(optimized, source):
    init, step = source_contract(source, "sum_squares")
    require((init, step) == ("0", "(+ acc (* i i))"), "expected sum of squares")
    items = ast.parse(source.read_bytes()).body
    require(
        len(items) == 2
        and isinstance(items[0], ast.FunctionDef)
        and isinstance(items[1], ast.Expr)
        and ast.unparse(items[1].value) == "print(sum_squares(10))",
        "expected the standalone constant-call example",
    )
    subprocess.run(
        ["opt-19", "-passes=verify", "-disable-output", "-"],
        input=optimized,
        text=True,
        check=True,
    )
    match = re.search(
        r"^define i32 @main\(\)[^\n]*\{\n(.*?)^\}", optimized, re.MULTILINE | re.DOTALL
    )
    require(match, "optimized main missing")
    blocks = {}
    for row in match[1].splitlines():
        row = row.partition(";")[0].strip()
        if not row:
            continue
        if row.endswith(":"):
            block = row[:-1]
            blocks[block] = []
        else:
            blocks[block].append(re.sub(r", !prof !\d+$", "", row))
    [header] = [
        b
        for b, rows in blocks.items()
        if any("@imre_signal_tripped" in r for r in rows)
    ]
    # The cursor phi is observed at the actual unsigned stop comparison.
    [cursor] = re.findall(r" = icmp ult i64 (%[\w.]+), 21$", match[1], re.MULTILINE)
    [total] = [
        r.split(" = ")[0]
        for r in blocks[header]
        if " = phi i64 " in r and r.split(" = ")[0] != cursor
    ]
    env = {}
    previous = None
    block = "entry"
    iterations = []
    stdout = []
    startup = []

    def read(s):
        return env[s] if s.startswith("%") else int(s) & MASK

    def go(target):
        nonlocal previous, block
        previous, block = block, target

    for _ in range(1000):
        rows = iter(blocks[block])
        phis = {}
        for row in rows:
            m = re.fullmatch(r"(%[\w.]+) = phi i(32|64) (.*)", row)
            if not m:
                break
            [v] = [
                v
                for v, p in re.findall(r"\[ ([\w%.-]+), %([\w.]+) \]", m[3])
                if p == previous
            ]
            phis[m[1]] = read(v)
        env.update(phis)
        if block == header:
            a, b = env[cursor], env[total]
            require(a & 1 and b & 1, "expected two immediate phi values")
            iterations.append([signed(a) // 2, signed(b) // 2])

        for ins in chain([row], rows):
            if ins in STARTUP:
                startup.append(ins)
                continue
            if m := re.fullmatch(r"br label %([\w.]+)", ins):
                go(m[1])
                break
            if m := re.fullmatch(
                r"br i1 (%[\w.]+), label %([\w.]+), label %([\w.]+)", ins
            ):
                go(m[2] if read(m[1]) else m[3])
                break
            if m := re.fullmatch(
                r"tail call void @imre_print_int\(i64 (%[\w.]+)\)", ins
            ):
                n = read(m[1])
                require(n & 1, "unsupported print of heap value")
                stdout.append(signed(n) // 2)
                continue
            if m := re.fullmatch(r"ret i32 (%[\w.]+)", ins):
                expected = [[i, sum(k * k for k in range(i))] for i in range(11)]
                require(
                    read(m[1]) == 0 and stdout == [285] and iterations == expected,
                    "O3 execution differs from Python",
                )
                require(
                    len(startup) == len(STARTUP) and set(startup) == STARTUP,
                    "unexpected startup",
                )
                return {
                    "optimized_llvm_sha256": hashlib.sha256(
                        optimized.encode()
                    ).hexdigest(),
                    "loop_header": header,
                    "cursor_phi": cursor,
                    "accumulator_phi": total,
                    "iteration_states": iterations,
                    "stdout": stdout,
                    "exit_status": 0,
                    "scope": "concrete O3 main for n=10 under normal runtime startup, I/O and no interruption",
                }
            var, sep, op = ins.partition(" = ")
            require(sep, "unmodeled instruction: " + ins)
            if (
                op == "load atomic i8, ptr @imre_signal_tripped monotonic, align 1"
                or op
                in (
                    "tail call i32 @imre_error_pending()",
                    "tail call i32 @imre_finish_stdio()",
                )
            ):
                val = 0
            elif m := re.fullmatch(r"icmp (eq|ult) i(?:8|32|64) (\S+), (\S+)", op):
                a, b = read(m[2]), read(m[3])
                val = a == b if m[1] == "eq" else a < b
            elif m := re.fullmatch(
                r"(lshr|and|or|add|mul) ((?:(?:disjoint|nuw|nsw) )*)i64 (\S+), (\S+)",
                op,
            ):
                a, b = read(m[3]), read(m[4])
                kind = m[1]
                flags = m[2].split()
                if kind == "lshr":
                    require(b < 64 and not flags, "invalid shift")
                    val = a >> b
                elif kind == "and":
                    require(not flags, "invalid and")
                    val = a & b
                elif kind == "or":
                    require(
                        not flags or flags == ["disjoint"] and not a & b,
                        "poison disjoint or",
                    )
                    val = a | b
                else:
                    exact = (
                        signed(a) + signed(b)
                        if kind == "add"
                        else signed(a) * signed(b)
                    )
                    raw = a + b if kind == "add" else a * b
                    require(
                        "nsw" not in flags or -(1 << 63) <= exact < (1 << 63),
                        "poison signed overflow",
                    )
                    require(
                        "nuw" not in flags or raw <= MASK, "poison unsigned overflow"
                    )
                    val = raw & MASK
            elif m := re.fullmatch(
                r"tail call \{ i64, i1 \} @llvm.sadd.with.overflow.i64\(i64 (\S+), i64 ([\w%.-]+)\)",
                op,
            ):
                n = signed(read(m[1])) + signed(read(m[2]))
                val = (n & MASK, not -(1 << 63) <= n < (1 << 63))
            elif m := re.fullmatch(r"extractvalue \{ i64, i1 \} (%[\w.]+), ([01])", op):
                val = read(m[1])[int(m[2])]
            else:
                raise ValueError("unmodeled reachable optimized instruction: " + ins)
            env[var] = val
        else:
            raise ValueError("missing terminator")
    raise ValueError("optimized example did not finish within the replay bound")
