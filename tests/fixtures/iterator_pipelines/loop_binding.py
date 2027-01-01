"""A loop target exists after the first successful bind."""

from pathlib import Path


def last(values: list[int]) -> int:
    for value in values:
        if value < 0:
            break
    else:
        print("exhausted")
    return value


def previous(rows: list[int], more: list[int]) -> int:
    for n in rows:
        pass
    for n in more:
        pass
    return n


def walk(base: Path) -> Path:
    for directory in (base, *base.parents):
        if directory.name == "anchor":
            return directory
    return directory


def run() -> None:
    print(last([7, 8]), last([9, -2, 11]))
    try:
        print(last([]))
    except UnboundLocalError as exc:
        print(str(exc))
    print(previous([1], []), previous([], [2]), previous([3], [4]))
    print(walk(Path("/a/anchor/b")), walk(Path("/a/b")))


run()
