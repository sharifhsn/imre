import os
from os import PathLike
from pathlib import Path


def transfer(value: PathLike[str] | int | str) -> int | str | os.PathLike[str]:
    return value


def show(file: str | os.PathLike[str] | int) -> None:
    if isinstance(file, int):
        print("fd", file, bool(file))
        return
    print("path", isinstance(file, str), isinstance(file, Path), os.fspath(file))


def write(path: os.PathLike[str], content: str) -> str:
    with open(path, "w", encoding="utf-8") as stream:
        stream.write(content)
    return os.fspath(path)


def inspect(path: str | PathLike[str] | None) -> None:
    if path is not None:
        print(os.fsdecode(path))
    else:
        print("missing")


item = Path("data-π.txt")
show(transfer(item))
show(transfer("plain"))
show(transfer(0))
show(transfer(-123))
show(transfer(123456789012345678901234567890))
print(write(item, "π\n"))
inspect(None)
inspect(item)
inspect("plain")
