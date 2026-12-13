"""Rename wasmtime's `wasm[0]::function[N]` frames in collapsed perf stacks.

usage: wasm_names.py CORE.wasm < collapsed > renamed

wasmtime's perfmap names a component's guest functions by index only. This
reads the function names from the core module's `name` section (link it with
`-C strip=none`) and substitutes them, so the flamegraph shows Rust and
Python-level symbols.
"""

import re
import sys


def leb(data: bytes, at: int) -> tuple[int, int]:
    value = shift = 0
    while True:
        byte = data[at]
        at += 1
        value |= (byte & 0x7F) << shift
        shift += 7
        if byte < 0x80:
            return value, at


def function_names(data: bytes) -> dict[int, str]:
    if data[:4] != b"\0asm":
        raise SystemExit("not a core wasm module")
    at = 8
    while at < len(data):
        section, at = data[at], at + 1
        size, at = leb(data, at)
        end = at + size
        if section == 0:
            length, name_at = leb(data, at)
            if data[name_at : name_at + length] == b"name":
                sub = name_at + length
                while sub < end:
                    kind, sub = data[sub], sub + 1
                    sub_size, sub = leb(data, sub)
                    if kind == 1:
                        names = {}
                        count, p = leb(data, sub)
                        for _ in range(count):
                            index, p = leb(data, p)
                            length, p = leb(data, p)
                            names[index] = data[p : p + length].decode("utf-8", "replace")
                            p += length
                        return names
                    sub += sub_size
        at = end
    raise SystemExit("no function names: link with -C strip=none")


def main() -> None:
    names = function_names(open(sys.argv[1], "rb").read())
    frame = re.compile(r"wasm\[0\]::function\[(\d+)\]")
    for line in sys.stdin:
        # Collapsed frames are ';'-separated; a name must not add separators.
        sys.stdout.write(frame.sub(
            lambda m: names.get(int(m.group(1)), m.group(0)).replace(";", ","), line))


main()
