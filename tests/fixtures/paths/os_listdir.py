import os
from os import listdir as entries
from pathlib import Path


class BytePath:
    def __fspath__(self) -> bytes:
        print("path")
        return b"eager"


def here() -> None:
    print("current")


assert entries() == os.listdir(path=here())
print(sorted(entries(Path("directory-link"))))
print(entries(BytePath())[0])
print(entries("empty-directory"))
names = os.listdir("eager")
Path("eager/later").write_bytes(b"")
print(names, sorted(entries("eager")))

try:
    entries(b"./missing//")
except FileNotFoundError as error:
    print(str(error))
try:
    entries("input.txt/")
except NotADirectoryError as error:
    print(str(error))
try:
    entries("bad\0name")
except ValueError as error:
    print(str(error))
