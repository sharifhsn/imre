"""Check the Python path loop, argument order and import aliases on POSIX."""

import os
from posixpath import join as lexical_join


def base() -> str:
    print("base")
    return "relative//"


def parts(items: list[str]) -> list[str]:
    print("tail")
    return items


def run(items: list[str]) -> None:
    print(os.path.join(base(), *parts(items)))
    print(lexical_join("/tmp", "first", *items, "last"))


run([])
run(["", "folder", "...", ""])
run(["a", "/xy", "z", "//abs", ""])
