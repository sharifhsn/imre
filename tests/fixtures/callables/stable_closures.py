"""Stable capture frames outlive their factories and own independent values."""

from typing import Callable


def scale(factor: int, tag: str, suffix: bytes, echo: bool) -> Callable[[int], int]:
    def apply(n: int) -> int:
        if echo:
            print(tag, suffix)
        return n * factor
    return apply


def combine(f: Callable[[int], int], extra: int) -> Callable[[int], int]:
    def combined(n: int) -> int:
        return f(n) + extra
    return combined


def total(x: int) -> int:
    def add(y: int) -> int:
        return x + y
    return sum(map(add, [1, 2, 3]))


def make(n: int) -> Callable[[int], int]:
    return combine(scale(n, "test-" + str(n), str(n).encode(), True), n + 1)


a = make(3)
b = make(2 ** 78)
print(a(4), b(5), a(9))
print(total(21))
