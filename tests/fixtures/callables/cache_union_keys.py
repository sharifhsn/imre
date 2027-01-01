"""Cache keys keep disjoint primitive alternatives separate."""

from functools import cache, lru_cache
from pathlib import Path


@lru_cache(2)
def kind(value: Path | str) -> int:
    print("miss")
    if isinstance(value, str):
        return 1
    return 2


@cache
def pair(item: int | str, other: int) -> int:
    print("pair", other)
    if isinstance(item, int):
        return item
    return -1


print(kind("a/file"))
print(kind(Path("a/file")))
print(kind(Path("a/./file")))
print(kind("a/file"))
print(kind("b"))
print(kind(Path("a/file")))
print(repr(kind.cache_info()))
kind.cache_clear()
print(kind(Path("a/file")))
print(pair(7, 3), pair("7", 3), pair(7, 3))
print(repr(pair.cache_info()))
