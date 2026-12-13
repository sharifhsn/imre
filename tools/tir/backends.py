#!/usr/bin/env python3
"""Compare real Linux AOT outputs against CPython and count integer slow paths."""

import argparse
import json
from pathlib import Path
import subprocess
import sys

from acceptance import BOUNDED, SUM

# --wrap counts references from generated code, not calls internal to the archive.
COUNTER = r"""
#include <stdint.h>
#include <stdio.h>
extern uintptr_t __real_imre_int_binary(uintptr_t, uintptr_t, uint32_t);
static unsigned long counts[3], interrupts;
extern _Bool __real_imre_typed_interrupt(void);
_Bool __wrap_imre_typed_interrupt(void) {
    ++interrupts;
    return __real_imre_typed_interrupt();
}
uintptr_t __wrap_imre_int_binary(uintptr_t a, uintptr_t b, uint32_t op) {
    if (op < 3) ++counts[op];
    return __real_imre_int_binary(a, b, op);
}
__attribute__((destructor)) static void report(void) {
    fprintf(stderr, "%lu %lu %lu\n", counts[0], counts[1], counts[2]);
    if (interrupts) fprintf(stderr, "unexpected interrupt slow path: %lu\n", interrupts);
}
"""
PROMOTE = """def square(n: int) -> int:
    return n * n
print(square(2147483647))
print(square(2147483648))
print(square(1267650600228229401496703205376))
"""
POLYNOMIAL = """def poly(x: int, y: int) -> int:
    return (x - y) * (x + y)
print(poly(y=3, x=-7))
print(poly(4611686018427387903, 1))
print(poly(-4611686018427387904, 1))
print(poly(1267650600228229401496703205381, -4611686018427387907))
print(4611686018427387903 + 1)
print(-4611686018427387904 - 1)
print(-4611686018427387904 * -1)
"""
RANGES = SUM + """print(sum_squares(-1267650600228229401496703205376))
print(sum_squares(0))
print(sum_squares(257))
def reverse(n: int) -> int:
    acc = 1
    for i in range(n, -5, -2):
        acc = acc * 3 + i
    else:
        acc += 100
    if acc > 100:
        acc = acc - 1
    return acc
print(reverse(46))
print(reverse(-7))
"""


def run(*cmd, check=True):
    result = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
    if check and result.returncode:
        raise RuntimeError(f"{cmd}: {result.stderr}")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("imre", type=Path)
    parser.add_argument("runtime", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--clang", default="clang-19")
    parser.add_argument("--python", default=sys.executable)
    args = parser.parse_args()
    imre, runtime, out = (p.resolve() for p in (args.imre, args.runtime, args.output))
    out.mkdir(parents=True, exist_ok=False)
    (out / "count.c").write_text(COUNTER)
    run(args.clang, "-c", out / "count.c", "-o", out / "count.o")
    results = {}
    for name, source, expected in [
        ("squares", SUM, [0, 0, 0]),
        ("bounded", BOUNDED, [0, 0, 0]),
        ("promote", PROMOTE, [0, 0, 2]),
        ("polynomial", POLYNOMIAL, None),
        ("ranges", RANGES, None),
    ]:
        path = out / f"{name}.py"
        path.write_text(source)
        oracle = run(args.python, "-I", path).stdout
        results[name] = {"stdout": oracle, "calls": {}}
        for backend, flags in [("llvm", []), ("cranelift", ["--target", "cranelift"])]:
            for level, linker in [("0", "bfd"), ("3", "lld")]:
                key = f"{backend}-O{level}-{linker}"
                exe = out / f"{name}-{key}"
                cmd = [
                    imre, "build", path, *flags, "--whole-program", "--no-cache",
                    "--runtime", runtime, "--clang", args.clang, "--opt-level", level,
                    "-C", f"link-arg=-fuse-ld={linker}",
                    "-C", "link-arg=-Wl,--wrap=imre_int_binary",
                    "-C", "link-arg=-Wl,--wrap=imre_typed_interrupt",
                    "-C", f"link-arg={out / 'count.o'}", "--verbose-link", "-o", exe,
                ]
                if backend == "cranelift":
                    cmd.extend(["--emit-clif", exe.with_suffix(".clif")])
                log = run(*cmd).stderr
                exe.with_suffix(".link").write_text(log)
                if backend == "cranelift" and ('.o"' not in log.split("count.o")[0] or '.ll"' in log):
                    raise RuntimeError(f"expected object input for {key}")
                result = run(exe)
                if "unexpected interrupt" in result.stderr:
                    raise RuntimeError(f"{exe}: {result.stderr}")
                counts = [int(n) for n in result.stderr.split()]
                if result.stdout != oracle or len(counts) != 3 or (
                    expected is not None and counts != expected
                ):
                    raise RuntimeError(f"{exe}: {result.stdout!r}, {counts}, expected {oracle!r}, {expected}")
                results[name]["calls"][key] = counts
                if backend == "cranelift" and level == "3" and name in ("bounded", "squares"):
                    trace = json.loads(run(imre, "explain", path, *flags).stdout)
                    if trace["clif"] != exe.with_suffix(".clif").read_text():
                        raise RuntimeError("Cranelift explain/build mismatch")
    bad = out / "unsupported.py"
    bad.write_text('print("hello")\n')
    refused = out / "refused"
    for extra in [[], ["--emit-llvm", out / "bad.ll"], ["--sanitize"]]:
        error = run(imre, "build", bad, "--target", "cranelift", "--runtime", runtime,
                    *extra, "-o", refused, check=False)
        if not error.returncode or "Cranelift" not in error.stderr or refused.exists():
            raise RuntimeError(f"expected a clean refusal for {extra}: {error}")
    (out / "results.json").write_text(json.dumps(results, indent=2) + "\n")
    print(out / "results.json")


if __name__ == "__main__":
    main()
