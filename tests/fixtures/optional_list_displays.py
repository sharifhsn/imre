"""A fresh list with missing entries has one invariant native payload."""

from pathlib import Path


def lengths(s: str | None) -> int:
    total = 0
    for item in [s, None, "", "name"]:
        if item is None:
            total += 1
        else:
            total += len(item)
    return total


def run() -> None:
    numbers = [None, 0, 1 << 100, None]
    alias = numbers
    alias[0] = -1
    alias.append(None)
    for n in numbers:
        print("absent" if n is None else str(n))
    flags = [False, None, True]
    for flag in flags:
        print(flag is None)
    print(lengths(None), lengths("hi"))
    paths: list[Path | None] = [Path("a"), None]
    for entry in paths:
        print(entry, end="/")
    for path in [None, Path("b")]:
        print(path, end="/")
    print()


run()
