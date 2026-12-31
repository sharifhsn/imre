"""Cache hit, eviction and evaluation order for a fixed keyword-only suffix."""

from functools import lru_cache


def mark(value: int) -> int:
    print("arg", value)
    return value


@lru_cache(maxsize=2)
def choose(text: str, *, active: bool, index: int) -> int:
    print("miss", text, active, index)
    if active:
        return index
    return 0


def exercise() -> None:
    for flag in [True, False, True]:
        print(choose("a", active=flag, index=mark(1)))
    print(choose("a", active=mark(2) > 1, index=mark(2)))
    print(choose("a", active=False, index=1))
    print(choose.cache_info())
    choose.cache_clear()
    print(choose.cache_info())


exercise()
