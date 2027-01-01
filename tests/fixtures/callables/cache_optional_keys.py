"""Cache None and immutable payloads without erasing their presence bits."""

from functools import cache, lru_cache
from pathlib import Path


@lru_cache(2)
def visit(path: Path | None) -> int:
    print("opening", path)
    return 0 if path is None else len(str(path))


@cache
def scale(number: int | None, factor: int) -> int:
    print("scale", number, factor)
    if number is None:
        return -1
    return number * factor


def run() -> None:
    print(visit(None), visit(Path("a/b")), visit(Path("a/./b")))
    print(visit(None), visit(Path("c")), visit(Path("a/b")))
    print(visit.cache_info())
    for path in [Path("a/b"), None]:
        print(path, end="|")
        print(str(path))
    print(scale(None, 3), scale(0, 3), scale(0, 4), scale(None, 3))
    power = 2**100
    print(scale(power, 5), scale(power - 1 + 1, 5))
    print(scale.cache_info())
    scale.cache_clear()
    print(scale(0, 3))


run()
