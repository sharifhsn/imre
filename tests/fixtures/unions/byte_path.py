from __future__ import annotations

import os
from pathlib import Path


class Stored:
    def __init__(self, name: bytes) -> None:
        self.name = name

    def __fspath__(self) -> bytes:
        print("path requested", self.name)
        if self.name == b"":
            raise ValueError("empty")
        return self.name


def passthrough(value: os.PathLike[bytes]) -> os.PathLike[bytes]:
    return value


def spell(value: str | bytes | os.PathLike[str] | os.PathLike[bytes]) -> None:
    print(isinstance(value, os.PathLike), isinstance(value, Stored))
    result = os.fspath(value)
    if isinstance(result, bytes):
        print("bytes", result)
    else:
        print("text", result)


file = Stored(b"data")
other = passthrough(file)
print("same", other is file)
spell(other)
spell(Path("folder"))
spell("plain")
spell(b"bytes")
try:
    spell(Stored(b""))
except ValueError as exc:
    print(str(exc))
