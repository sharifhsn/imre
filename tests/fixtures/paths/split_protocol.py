"""Resolve a path-like receiver once per split and retain the spelling type."""

import os
from pathlib import Path
from typing import Union

Text = Union[str, "os.PathLike[str]"]


class Spelling:
    def __init__(self, raw: str | bytes) -> None:
        self.raw = raw
        self.calls = 0

    def __fspath__(self) -> str | bytes:
        self.calls += 1
        return self.raw


def split_name(name: Text) -> None:
    root, suffix = os.path.splitext(name)
    print(root, suffix)


def parts(name: str | bytes) -> None:
    source = Spelling(name)
    head, tail = os.path.split(source)
    stem, suffix = os.path.splitext(source)
    print(source.calls, head, tail, stem, suffix)


def run() -> None:
    split_name("a.b/.file")
    split_name(Path("δ/.file.data"))
    parts("/µ/..abc.ext")
    parts(b"/abc/.file.\xff")


run()
