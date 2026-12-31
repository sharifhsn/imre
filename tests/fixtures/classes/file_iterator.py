from collections.abc import Iterator
import typing as t
from typing import AnyStr


class Reader:
    _f: t.IO[t.Any] | None

    def __init__(self, handle: t.IO[t.Any] | None) -> None:
        self._f = handle

    def open(self) -> None:
        print("open")

    def __iter__(self) -> Iterator[AnyStr]:
        self.open()
        if self._f is None:
            raise TypeError("no file")
        return iter(self._f)


def display(line: str | bytes) -> None:
    if isinstance(line, bytes):
        print("binary", line)
    else:
        print("text", line.strip())


with open("data", "w") as output:
    output.write("one\ntwo\n")
with open("data") as f:
    source = Reader(f)
    first = iter(source)
    print("ready", first is source._f)
    display(next(first))
    for line in source:
        display(line)
with open("data", "rb") as b:
    for chunk in Reader(b):
        display(chunk)
try:
    iter(Reader(None))
except TypeError as error:
    print(str(error))
try:
    iter(source)
except ValueError as error:
    print(str(error))
