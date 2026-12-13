#!/usr/bin/env python3
"""Where a wasm module's data section comes from, from a wasm-ld link map.

usage: data_sizes.py link.map [--top N]

Link with `-C link-arg=-Wl,--Map=link.map`. Sums each input section in the
DATA output (.rodata, .data, .bss...) by owner: the Rust crate an archive
member belongs to, the compiled Python program, or a C library, and lists
the largest single items.
"""

import re
import sys
from collections import Counter

LINE = re.compile(r"^\s*([0-9a-f-]+)\s+([0-9a-f]+)\s+([0-9a-f]+)\s+(\S.*)$")
MEMBER = re.compile(r"\(([A-Za-z0-9_]+)-[0-9a-f]+\.")


def owner(path):
    if "/tmp/imre-" in path:
        return "python program (generated)"
    m = MEMBER.search(path)
    if m:
        return m.group(1)
    if "wasi-sysroot" in path or "libc" in path or "clang" in path:
        return "C: wasi-libc / compiler-rt"
    return path.rsplit("/", 1)[-1].split("(")[0]


def main():
    lines = open(sys.argv[1]).read().splitlines()
    top = int(sys.argv[sys.argv.index("--top") + 1]) if "--top" in sys.argv else 25
    in_data, section = False, None
    by_owner, by_section, items = Counter(), Counter(), []
    for line in lines:
        m = LINE.match(line)
        if not m:
            continue
        _, _, size, rest = m.groups()
        indent = len(line) - len(line.lstrip())
        if rest.strip() in ("DATA",) or rest.strip().startswith("DATA"):
            in_data = True
            continue
        if not in_data:
            continue
        if re.match(r"^[A-Z]", rest.strip()) and " " not in rest.strip():
            break  # next output section (CUSTOM, etc.)
        if rest.startswith(".") and indent < 12:
            section = rest.strip()
            continue
        if ":(" in rest:
            path, sym = rest.strip().rsplit(":(", 1)
            n = int(size, 16)
            o = owner(path)
            by_owner[o] += n
            by_section[section] += n
            items.append((n, o, sym.rstrip(")")))
    total = sum(by_owner.values())
    print(f"data: {total:,} bytes in {len(items):,} input sections")
    for o, n in by_owner.most_common(20):
        print(f"  owner   {o:34} {n:>12,}  {n / total:5.1%}")
    print(f"largest {top}:")
    for n, o, sym in sorted(items, reverse=True)[:top]:
        print(f"  {n:>10,}  {o:24} {sym[:110]}")


if __name__ == "__main__":
    main()
