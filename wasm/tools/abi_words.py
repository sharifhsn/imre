#!/usr/bin/env python3
"""Rewrite `usize` to `Word` in imre-runtime's C ABI.

Generated code passes every non-pointer integer word as LLVM i64, so on 32-bit
targets a `usize` in an `extern "C"` signature would not match. Touches only
signatures of `extern "C" fn` items and `extern "C" fn(...)` pointer types.
`extern "C" { ... }` import blocks are left alone: they declare libc and the
runtime's own C helpers, whose `size_t` really is pointer-sized.
On 64-bit targets `Word` is `usize`, so the change is a no-op there.
Usage: abi_words.py SRC_DIR   (prints a per-file count)
"""
import re, sys, pathlib

WORD = re.compile(r"\busize\b")
FN_ITEM = re.compile(r'extern\s+"C"\s+fn\b')
BLOCK = re.compile(r'extern\s+"C"\s*\{')

def span_signature(s, i):
    """From index i (at `extern "C" fn`), return end of signature: the `{` or
    `;` at bracket depth 0 after the parameter list, or for a pointer type the
    end of the type (`,` `)` `;` `=` `>` `{` at depth 0 after the params)."""
    j = s.index("(", i)
    depth = 0
    k = j
    while True:
        c = s[k]
        if c in "([":
            depth += 1
        elif c in ")]":
            depth -= 1
            if depth == 0:
                break
        k += 1
    k += 1
    # return type
    depth = 0
    while k < len(s):
        c = s[k]
        if s.startswith("->", k):
            k += 2
            continue
        if c in "(<[":
            depth += 1
        elif c in ")>]":
            if depth == 0:
                return k
            depth -= 1
        elif depth == 0 and (c in "{;,=" or s.startswith("where", k)):
            return k
        k += 1
    return k

def block_end(s, i):
    j = s.index("{", i)
    depth = 0
    for k in range(j, len(s)):
        if s[k] == "{":
            depth += 1
        elif s[k] == "}":
            depth -= 1
            if depth == 0:
                return k
    raise ValueError("unbalanced extern block")

def rewrite(s):
    spans = []
    for m in FN_ITEM.finditer(s):
        spans.append((m.start(), span_signature(s, m.start())))
    spans.sort()
    out, last, n = [], 0, 0
    for a, b in spans:
        if a < last:  # nested in an extern block already handled
            continue
        seg, c = WORD.subn("Word", s[a:b])
        n += c
        out.append(s[last:a]); out.append(seg); last = b
    out.append(s[last:])
    return "".join(out), n

def add_import(s):
    if re.search(r"^use crate::Word;", s, re.M):
        return s
    lines = s.split("\n")
    i = 0
    while i < len(lines) and (lines[i].startswith("//!") or lines[i].startswith("#![")):
        i += 1
    lines.insert(i, "use crate::Word;")
    return "\n".join(lines)

total = 0
root = pathlib.Path(sys.argv[1])
for p in sorted(root.rglob("*.rs")):
    s = p.read_text()
    t, n = rewrite(s)
    if n:
        if p.resolve() != (root / "lib.rs").resolve():
            t = add_import(t)
        p.write_text(t)
        total += n
        print(f"{n:5d} {p.relative_to(root)}")
print(f"{total:5d} total")
