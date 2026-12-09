"""Module values holding callables, and a function name rebound to a callable."""

from typing import Callable


class Cache:
    def __init__(self) -> None:
        self.values: dict[str, int] = {}

    def set(self, key: str, value: int) -> None:
        self.values[key] = value

    def get(self, key: str) -> int:
        return self.values.get(key, -1)


def deprecated(name: str, fn: Callable[[int], int]) -> Callable[[int], int]:
    def inner(value: int) -> int:
        print(f"{name} is deprecated")
        return fn(value)

    return inner


def lower_key(parts: dict[str, str]) -> str:
    return "|".join(parts[name].lower() for name in sorted(parts))


def strict_key(parts: dict[str, str]) -> str:
    return "|".join(parts[name] for name in sorted(parts))


_CACHE = Cache()
set_value = _CACHE.set
get_value = _CACHE.get
key_fn_by_scheme: dict[str, Callable[[dict[str, str]], str]] = {"http": lower_key, "https": strict_key}


def scale(value: int) -> int:
    return value * 10


print(scale(1))
scale_old = deprecated("scale_old", scale)
print(scale_old(2))


def legacy(value: int) -> int:
    return value + 1


print(legacy(1))
legacy = deprecated("legacy", legacy)
print(legacy(2))


def use() -> int:
    return legacy(3) + scale(1)


def main() -> None:
    set_value("a", 1)
    print(get_value("a"), get_value("b"))
    print(_CACHE.values)
    print([key_fn_by_scheme[scheme]({"host": "Example", "scheme": scheme}) for scheme in sorted(key_fn_by_scheme)])
    print(use(), legacy(0), scale_old(0))


main()
