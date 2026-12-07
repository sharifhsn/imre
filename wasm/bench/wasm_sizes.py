#!/usr/bin/env python3
"""Where the bytes of a wasm module go.

usage: wasm_sizes.py module.wasm [--json]

Reads the section table, the code section's function bodies and the `name`
custom section (function names), then sums function body sizes by owner:
the Python program (Imre-generated code), the Imre runtime, Rust std/core,
other Rust crates (by crate name), wasi-libc and C libraries, and the fiber
backend. Without a name section, only the section table is reported.
"""

import json
import re
import sys
from collections import Counter

SECTIONS = {0: "custom", 1: "type", 2: "import", 3: "function", 4: "table", 5: "memory",
            6: "global", 7: "export", 8: "start", 9: "element", 10: "code", 11: "data",
            12: "datacount", 13: "tag"}


def leb(data, i):
    result = shift = 0
    while True:
        byte = data[i]
        i += 1
        result |= (byte & 0x7F) << shift
        shift += 7
        if byte < 0x80:
            return result, i


def name(data, i):
    n, i = leb(data, i)
    return data[i:i + n].decode("utf-8", "replace"), i + n


def parse(data):
    assert data[:4] == b"\0asm", "not a wasm module"
    i = 8
    sections, imported, bodies, names = Counter(), 0, [], {}
    while i < len(data):
        sid = data[i]
        size, j = leb(data, i + 1)
        end = j + size
        label = SECTIONS.get(sid, f"id{sid}")
        if sid == 0:
            cname, k = name(data, j)
            label = f"custom:{cname}"
            if cname == "name":
                while k < end:
                    sub = data[k]
                    sub_size, k2 = leb(data, k + 1)
                    if sub == 1:
                        count, m = leb(data, k2)
                        for _ in range(count):
                            idx, m = leb(data, m)
                            fname, m = name(data, m)
                            names[idx] = fname
                    k = k2 + sub_size
        elif sid == 2:
            count, k = leb(data, j)
            for _ in range(count):
                _, k = name(data, k)
                _, k = name(data, k)
                kind = data[k]
                k += 1
                if kind == 0:
                    imported += 1
                    _, k = leb(data, k)
                elif kind == 1:
                    k += 1
                    flags, k = leb(data, k)
                    _, k = leb(data, k)
                    if flags & 1:
                        _, k = leb(data, k)
                elif kind == 2:
                    flags, k = leb(data, k)
                    _, k = leb(data, k)
                    if flags & 1:
                        _, k = leb(data, k)
                elif kind == 3:
                    k += 2
                elif kind == 4:
                    k += 1
                    _, k = leb(data, k)
        elif sid == 10:
            count, k = leb(data, j)
            for n in range(count):
                body, k2 = leb(data, k)
                bodies.append((imported + n, body + (k2 - k)))
                k = k2 + body
        sections[label] += end - i
        i = end
    return sections, bodies, names


RUST_STD = {"core", "alloc", "std", "compiler_builtins", "hashbrown", "std_detect", "rustc_demangle",
            "dlmalloc", "addr2line", "gimli", "miniz_oxide", "panic_unwind", "panic_abort"}
# Functions the Imre compiler emits for the program: the WASI entry point and
# numbered functions, frames and callables.
PROGRAM = re.compile(r"^(__main_void|__main_argc_argv|fn_\d+|callable_\d+)")
CRATE = re.compile(r"(?<![:\w])[A-Za-z_][A-Za-z0-9_]*(?=::)")


def owner(fname):
    """Group a demangled wasm-ld function name by who it belongs to.

    Generic code instantiated for a crate's types (`<alloc::vec::Vec<
    imre_runtime::...>>::push`) counts for the first non-std crate it names.
    """
    if PROGRAM.match(fname):
        return "python program (generated)"
    if fname.startswith("imre_fiber") or fname.startswith("asyncify"):
        return "fiber backend"
    crates = CRATE.findall(fname)
    if not crates:
        return "imre runtime (C ABI exports)" if fname.startswith("imre_") else "C: wasi-libc and C libraries"
    other = [c for c in crates if c not in RUST_STD]
    crate = other[0] if other else crates[0]
    if crate == "imre_runtime":
        return "imre runtime"
    if crate in RUST_STD:
        return "rust std/core/alloc"
    return f"crate {crate}"


def main():
    path = sys.argv[1]
    data = open(path, "rb").read()
    sections, bodies, names = parse(data)
    groups = Counter()
    for idx, size in bodies:
        groups[owner(names.get(idx, f"func{idx}"))] += size
    result = {"file": path, "bytes": len(data), "sections": dict(sections.most_common()),
              "code_by_owner": dict(groups.most_common()), "named_functions": len(names)}
    if "--json" in sys.argv:
        print(json.dumps(result, indent=1))
        return
    print(f"{path}: {len(data):,} bytes, {len(bodies)} functions, {len(names)} named")
    for label, size in sections.most_common():
        print(f"  section {label:24} {size:>12,}")
    for label, size in groups.most_common(15):
        print(f"  code    {label:24} {size:>12,}")


if __name__ == "__main__":
    main()
