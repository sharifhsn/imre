"""Each function has its own call evidence for the same TypeVar declaration."""
import collections.abc as cabc
from typing import TypeVar


T = TypeVar("T")
U = TypeVar("U")


def first(values: list[T]) -> T:
    return values[0]


def keep(value: T) -> T:
    return value


def replace(values: list[T], value: T) -> T:
    before = values[0]
    values[0] = value
    return before


def singletons(values: cabc.Iterable[T]) -> list[tuple[T, ...]]:
    return [(v,) for v in values]


def choose(values: tuple[T, ...], default: U) -> U:
    print(values[0])
    return default


def run() -> None:
    large = [2 ** 82, -3]
    words = ["one", "two"]
    print(first(large) + first([3, 4]))
    print(keep(b"data"), keep(b"again"))
    print(replace(words, "other"), words[0])
    print(singletons(words))
    print(choose((1, 2), "string"))


run()
