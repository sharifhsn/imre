"""Variable tuple keys compare across independently allocated layouts."""

from functools import lru_cache


@lru_cache(2)
def cached(names: tuple[str, ...]) -> int:
    print("miss", len(names))
    return len(names)


def build(parts: list[str]) -> tuple[str, ...]:
    return tuple(part for part in parts)


def exercise() -> None:
    names = ["a", "β"]
    print(cached(build(names)), cached(("a", "β")))
    print(cached(build([])), cached(build([])))
    print(cached(build(names)))
    print(cached(build(["β", "a"])), cached(build([])))
    print(repr(cached.cache_info()))
    keys: dict[tuple[str, ...], int] = {}
    keys[build(names)] = 11
    keys[build(names)] += 5
    print(len(keys), keys[build(["a", "β"])])
    nested: dict[tuple[int, tuple[str, ...]], str] = {}
    nested[(1, build(names))] = "found"
    print(nested[(1, build(names))])
    del keys[build(names)]
    print(len(keys))


exercise()
