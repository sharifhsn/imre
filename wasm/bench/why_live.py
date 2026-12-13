#!/usr/bin/env python3
"""Why is a crate's code linked into a wasm module? Retaining paths from _start.

usage: why_live.py module.wasm PATTERN [PATTERN...] [--map link.map] [--wasm-tools PATH]

Reads the module through `wasm-tools print` (the name section is already
demangled) and builds a reference graph rooted at `_start`:

- direct calls (call, return_call, ref.func);
- a constant address in code that falls inside a data object (a vtable, a
  static) references every function-table index and every data address
  stored in that object. Function pointers in data are table indices, so
  this follows trait objects and function-pointer tables to their real user.

With `--map` (from `-Wl,--Map=link.map`), each data object is bounded by its
input section; without it, 16 words are scanned. For each PATTERN (a
substring of function names, e.g. `unicode_names2`) it prints the code size
that matches and the shortest chains that keep it.
"""

import bisect
import re
import struct
import subprocess
import sys
from collections import defaultdict, deque

ID = r'\$(?:"((?:[^"\\]|\\.)*)"|([^\s()"]+))'
FUNC = re.compile(r"^  \(func " + ID)
CALL = re.compile(r"\b(?:call|return_call|ref\.func) " + ID)
CONST = re.compile(r"\bi32\.const (-?\d+)")
ELEM = re.compile(r"^  \(elem \(;\d+;\) \(i32\.const (\d+)\) func (.*)\)$")
DATA = re.compile(r'^  \(data \S+ \(;\d+;\) \(i32\.const (\d+)\) "(.*)"\)$')
NAME = re.compile(ID)
MAP = re.compile(r"^\s*([0-9a-f]+)\s+[0-9a-f]+\s+([0-9a-f]+)\s+\S.*:\(\.(?:rodata|data)")


def ident(match):
    return match.group(1) if match.group(1) is not None else match.group(2)


def unescape(text):
    out, i = bytearray(), 0
    simple = {"n": 10, "t": 9, "r": 13, '"': 34, "'": 39, "\\": 92}
    while i < len(text):
        c = text[i]
        if c == "\\":
            nxt = text[i + 1]
            if nxt in simple:
                out.append(simple[nxt])
                i += 2
            elif nxt == "u":  # \u{...}
                end = text.index("}", i)
                out += chr(int(text[i + 3 : end], 16)).encode()
                i = end + 1
            else:
                out.append(int(text[i + 1 : i + 3], 16))
                i += 3
        else:
            out += c.encode()
            i += 1
    return bytes(out)


def main():
    args = sys.argv[1:]
    opts = {}
    for flag in ("--wasm-tools", "--map"):
        if flag in args:
            i = args.index(flag)
            opts[flag] = args[i + 1]
            del args[i : i + 2]
    module, patterns = args[0], args[1:]
    text = subprocess.run([opts.get("--wasm-tools", "wasm-tools"), "print", module],
                          capture_output=True, text=True, check=True).stdout
    calls, consts, size = defaultdict(set), defaultdict(set), defaultdict(int)
    table = {}
    memory = {}  # segment base -> bytes
    current = None
    for line in text.splitlines():
        m = FUNC.match(line)
        if m:
            current = ident(m)
            continue
        e = ELEM.match(line)
        if e:
            base = int(e.group(1))
            for k, n in enumerate(NAME.finditer(e.group(2))):
                table[base + k] = ident(n)
            current = None
            continue
        d = DATA.match(line)
        if d:
            memory[int(d.group(1))] = unescape(d.group(2))
            current = None
            continue
        if current is None:
            continue
        size[current] += 1  # instructions, a proxy for code size
        for c in CALL.finditer(line):
            calls[current].add(ident(c))
        for c in CONST.finditer(line):
            consts[current].add(int(c.group(1)) & 0xFFFFFFFF)

    bases = sorted(memory)
    lo, hi = bases[0], max(b + len(memory[b]) for b in bases)

    def word(addr):
        i = bisect.bisect_right(bases, addr) - 1
        if i < 0:
            return None
        seg = memory[bases[i]]
        off = addr - bases[i]
        return struct.unpack_from("<I", seg, off)[0] if 0 <= off <= len(seg) - 4 else None

    objects = []  # (start, end) of each data input section
    if "--map" in opts:
        for line in open(opts["--map"]):
            m = MAP.match(line)
            if m:
                start, length = int(m.group(1), 16), int(m.group(2), 16)
                objects.append((start, start + max(length, 4)))
        objects.sort()
    starts = [s for s, _ in objects]

    def extent(addr):
        if objects:
            i = bisect.bisect_right(starts, addr) - 1
            if i >= 0 and objects[i][0] <= addr < objects[i][1]:
                return objects[i]
            return (addr, addr)
        return (addr, addr + 64)

    def data_refs(addr):
        """Functions and data objects stored in the object containing addr."""
        start, end = extent(addr)
        funcs, datas = set(), set()
        for a in range(start - start % 4, end, 4):
            w = word(a)
            if w is None:
                continue
            if w in table:
                funcs.add(table[w])
            if lo <= w < hi and extent(w)[0] != start:
                datas.add(extent(w)[0])
        return funcs, datas

    # Graph nodes: function names, and ("data", start) objects.
    parent = {"_start": None}
    queue = deque(["_start"])
    while queue:
        node = queue.popleft()
        if isinstance(node, tuple):
            funcs, datas = data_refs(node[1])
            succ = list(funcs) + [("data", s) for s in datas]
        else:
            succ = list(calls[node]) + [("data", extent(a)[0]) for a in consts[node] if lo <= a < hi]
        for nxt in succ:
            if nxt not in parent:
                parent[nxt] = node
                queue.append(nxt)

    def label(node):
        return f"[data object at {node[1]:#x}]" if isinstance(node, tuple) else node[:150]

    def chain(f):
        out = []
        while f is not None:
            out.append(f)
            f = parent.get(f)
        return [label(x) for x in reversed(out) if not isinstance(x, tuple)]

    total = sum(size.values())
    unreached = sum(size[f] for f in size if f not in parent)
    print(f"{len(size):,} functions, {total:,} instructions; {unreached:,} not reached from _start by this graph")
    for pattern in patterns:
        hits = [f for f in size if pattern in f]
        n = sum(size[f] for f in hits)
        print(f"== {pattern}: {len(hits)} functions, {n:,} instructions ({n / max(total, 1):.1%})")
        entries = [f for f in hits if f in parent and not (isinstance(parent[f], str) and pattern in parent[f])]
        seen = set()
        for f in sorted(entries, key=lambda f: len(chain(f))):
            c = chain(f)
            key = c[-2] if len(c) > 1 else c[-1]
            if key in seen:
                continue
            seen.add(key)
            print("   " + "\n    -> ".join(c))
            if len(seen) >= 4:
                break


if __name__ == "__main__":
    main()
