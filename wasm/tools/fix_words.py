#!/usr/bin/env python3
"""Apply Word conversions where rustc reports a usize/u64 mismatch on wasm32.

On 64-bit targets `Word` is `usize`, so every usize/u64 mismatch the wasm32
check reports involves `Word`: the expression gets `crate::to_word(..)` or
`crate::word_to_usize(..)`, which are identities on native targets.

usage: fix_words.py < cargo-check-json   (one round; rerun until stable)
"""
import json, re, sys, collections

LABEL = re.compile(r"expected `(u64|usize)`, found `(usize|u64)`")
INDEX = re.compile(r"slice indices are of type `usize`")
edits = collections.defaultdict(dict)  # file -> {(start,end): wrapper}

def add(span, wrapper):
    if span.get("expansion"):
        return
    edits[span["file_name"]][(span["byte_start"], span["byte_end"])] = wrapper

def visit(diag):
    for span in diag.get("spans", []):
        label = span.get("label") or ""
        m = LABEL.search(label)
        if m and m.group(1) != m.group(2):
            add(span, "crate::to_word" if m.group(1) == "u64" else "crate::word_to_usize")
        elif INDEX.search(label) or (INDEX.search(diag.get("message", "")) and span.get("is_primary")):
            if "`u64`" in diag.get("message", "") or "u64" in label:
                add(span, "crate::word_to_usize")
    for child in diag.get("children", []):
        visit(child)

for line in sys.stdin:
    try:
        msg = json.loads(line)
    except ValueError:
        continue
    if msg.get("reason") == "compiler-message" and msg["message"].get("level") == "error":
        visit(msg["message"])

total = 0
for path, spans in edits.items():
    data = open(path, "rb").read()
    # Keep innermost spans when they nest; the outer ones come back next round.
    chosen = []
    for (a, b), w in sorted(spans.items(), key=lambda kv: kv[0][1] - kv[0][0]):
        if any(not (b <= c or a >= d) for (c, d), _ in chosen):
            continue
        chosen.append(((a, b), w))
    for (a, b), w in sorted(chosen, reverse=True):
        expr = data[a:b]
        # a method or field name is not an expression
        if expr.startswith(w.encode() + b"(") or data[a - 1:a] == b".":
            continue
        data = data[:a] + w.encode() + b"(" + expr + b")" + data[b:]
        total += 1
    open(path, "wb").write(data)
print(f"wrapped {total} expressions in {len(edits)} files")

# A round trip left behind after a type became Word: drop both conversions.
import pathlib, re
ROUND = re.compile(r"crate::(?:to_word|word_to_usize)\(crate::(?:word_to_usize|to_word)\(((?:[^()]|\((?:[^()]|\([^()]*\))*\))*)\)\)")
removed = 0
for path in pathlib.Path("crates/imre-runtime/src").rglob("*.rs"):
    text = path.read_text()
    new, n = ROUND.subn(r"\1", text)
    if n:
        path.write_text(new)
        removed += n
print(f"removed {removed} round trips")
