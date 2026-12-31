import io
import os
from pathlib import Path


def show(path: str | bytes | Path | int, mode: str) -> None:
    f = open(path, mode)
    print(repr(f))
    f.close()
    print(repr(f))


with open("name", "wt", encoding="utf-8") as out:
    print(repr(out))
print(repr(out))
with open("name") as inp:
    print(str(inp))
with Path("name").open("tr", encoding="UTF-8", newline="") as path_input:
    print(repr(path_input))
with Path("name").open("tw", encoding="latin1") as path_out:
    print(repr(path_out))
show("name", "wt")
show("name", "t+r")
show(b"b'\\\x80", "wb")
show("quoted'\t\n", "w")
show("name", "wb")
show(Path("name"), "rb")
show(b"name", "br+")
show(b"name", "at")
show(os.open("name", os.O_RDONLY), "r")
show(os.open("name", os.O_RDONLY), "rb")
with open("name", "wb") as raw:
    text = io.TextIOWrapper(raw, encoding="utf-8")
    print(repr(text))
    text.close()
    print(repr(text))

with open("name", "rb") as source:
    other = io.TextIOWrapper(source)
    print(repr(other))
    other.detach()
    print(repr(other))
