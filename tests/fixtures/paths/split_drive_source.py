"""Check the POSIX drive contract for text, bytes and a path provider."""
import os
from pathlib import Path
from posixpath import splitdrive as split


class Name:
    def __init__(self, text: str) -> None:
        self.text = text
        self.reads = 0

    def __fspath__(self) -> str:
        self.reads += 1
        return self.text


print(os.path.splitdrive("C:/library"))
print(split(p="//host/µ"))
print(split(b"/bytes/\xff"))
print(split(Path("/tmp/a")))
item = Name("Λ/")
print(split(item), item.reads)
