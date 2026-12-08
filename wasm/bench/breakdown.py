"""Fine-grained byte breakdown of a shipped Imre module.

usage (from the repo root): python3 wasm/bench/breakdown.py OZ_NAMED.wasm LINK.map MAIN.wasm > breakdown.json

LINK.map: relink with `-C link-arg=-Wl,--Map=LINK.map`; OZ_NAMED.wasm: the merged
core module after `wasm-opt -Oz -g` (names kept). Feeds the /wasm/ page drill-down.
Code: function bodies after -Oz, grouped by owner and module path.
Data: DATA input sections from the wasm-ld map, grouped by kind.
"""
import json, re, sys
from collections import Counter, defaultdict
sys.path.insert(0, "wasm/bench")
from wasm_sizes import parse, owner, RUST_STD

oz, mapfile, main_wasm = sys.argv[1:4]
_, bodies, names = parse(open(oz, "rb").read())

# --- C symbol -> library member, from the map's CODE section
LINE = re.compile(r"^\s*([0-9a-f-]+)\s+([0-9a-f]+)\s+([0-9a-f]+)\s+(\S.*)$")
member, current, section = {}, None, None
data_items = []
for line in open(mapfile):
    m = LINE.match(line)
    if not m:
        continue
    _, off, size, rest = m.groups()
    if rest.isupper() and not rest.startswith(("/", ".")):
        section = rest
        continue
    if ":(" in rest:
        current = rest
        if section == "DATA":
            data_items.append((int(size, 16), int(off, 16), rest))
    elif section == "CODE" and current:
        member[rest.strip()] = current

def c_group(fname):
    src = member.get(fname, "")
    lib = re.search(r"/(lib[\w-]+)\.a\(([^)]+)\)", src)
    if not lib:
        return "other"
    archive, obj = lib.groups()
    obj = obj.replace(".o", "")
    if archive == "libc":
        if fname in ("malloc", "free", "realloc", "calloc", "aligned_alloc", "posix_memalign") or "dlmalloc" in obj or obj in ("malloc", "dlmalloc"):
            return "malloc"
        if re.match(r"(v?s?n?f?printf|fmt_fp|printf_core|.*scanf|strto|fwrite|fputs|__stdio|fflush|__towrite|out|pad|getint|pop_arg)", fname) or "printf" in obj or "stdio" in src:
            return "stdio and printf"
        if re.match(r"(exp|log|pow|sin|cos|tan|a?sinh?|a?cosh?|a?tanh?|atan2?|fmod|sqrt|cbrt|hypot|frexp|ldexp|scalbn|round|floor|ceil|trunc|fma|rem|__)", fname) and ("math" in src or re.match(r"(exp|log|pow|sin|cos|tan|fmod|hypot|frexp|cbrt|atan|asin|acos|sinh|cosh|tanh|__rem|__sin|__cos|__tan|__exp|__log|__math)", fname)):
            return "math"
        if obj.startswith(("wasip2", "descriptor", "streams", "sockets", "__wasilibc", "wasi")) or fname.startswith(("wasi", "__wasi", "descriptor", "__wasilibc")):
            return "WASI 0.2 glue"
        return "other libc"
    if "compiler_rt" in archive or "clang_rt" in archive or archive.startswith("libclang"):
        return "compiler-rt"
    if archive.startswith("libwasi-emulated"):
        return "emulation"
    return archive

def runtime_module(fname):
    m = re.search(r"imre_runtime::((?:[a-z_][a-z0-9_]*::){0,2})", fname)
    if not m:
        return "other"
    parts = [p for p in m.group(1).split("::") if p and not p[0].isupper()]
    return "::".join(parts[:2]) or "(crate root)"

def std_module(fname):
    m = re.search(r"\b(core|alloc|std|hashbrown|compiler_builtins|dlmalloc)::([a-z_0-9]+)", fname)
    return f"{m.group(1)}::{m.group(2)}" if m else "other"

code = defaultdict(Counter)
for idx, size in bodies:
    fname = names.get(idx, "")
    who = owner(fname)
    if fname == "_start":
        code["Your program"]["start-up (main and init, inlined)"] += size; continue
    if not fname:
        code["Optimizer-made helpers"]["unnamed"] += size; continue
    if re.match(r"<(char|str|bool|u8|u16|u32|u64|i8|i16|i32|i64|f32|f64|usize|isize|\[)", fname) and "imre_runtime" not in fname:
        code["Rust standard library"]["core primitives"] += size; continue
    if who == "imre runtime":
        code["Imre runtime"][runtime_module(fname)] += size
    elif who == "imre runtime (C ABI exports)":
        code["Imre runtime"]["C-ABI entry points"] += size
    elif who == "rust std/core/alloc":
        code["Rust standard library"][std_module(fname)] += size
    elif who.startswith("C:"):
        code["C libraries"][c_group(fname)] += size
    elif who == "python program (generated)":
        code["Your program"]["hello.py"] += size
    elif who == "fiber backend":
        code["Your program"]["fiber backend"] += size
    else:
        code["Rust crates"][who.replace("crate ", "")] += size

mod = open(main_wasm, "rb").read()
def data_kind(size, off, rest):
    sec = rest.split(":(")[1][:-1]
    who = re.search(r"\(([A-Za-z0-9_]+)-[0-9a-f]+\.", rest)
    who = who.group(1) if who else ("C" if ("libc" in rest or "clang" in rest) else "internal")
    b = mod[off:off + size]
    if who == "unicode_case_mapping" or "core7unicode" in sec or "unicode" in sec.lower():
        return "Unicode tables", "case mapping and properties"
    if who == "imre_ast" and size == 35328:
        return "Codec tables", "69 single-byte charmaps"
    if who == "imre_ast" and b"cp1026" in b:
        return "Codec tables", "codec names"
    if who == "imre_runtime" and size > 30000:
        return "Unicode tables", "general categories"
    if who == "imre_runtime" and size in (5400, 5248, 8516):
        return "Unicode tables", "case and space ranges"
    if who in ("zmij", "ryu", "itoa") or "dec2flt" in sec or "flt2dec" in sec or "POW10" in sec:
        return "Number formatting", "float and int tables"
    if who == "num_bigint":
        return "Number formatting", "big-integer radix tables"
    if sec.startswith(".bss") or sec.startswith(".tbss"):
        return "Zeroed state", who
    printable = sum(32 <= c < 127 or c in (9, 10) for c in b) / max(size, 1)
    if who == "internal" or printable > 0.9:
        return "Text", "error messages and names"
    if who == "C":
        return "C libraries", "libc tables"
    if who == "imre_runtime":
        return "Runtime tables", "dispatch and lookup tables"
    if who in RUST_STD:
        return "Rust standard library", who
    return "Other crates", who

data = defaultdict(Counter)
for size, off, rest in data_items:
    k, sub = data_kind(size, off, rest)
    data[k][sub] += size

out = {"code": {k: dict(v.most_common()) for k, v in code.items()},
       "data": {k: dict(v.most_common()) for k, v in data.items()}}
json.dump(out, sys.stdout, indent=1)
