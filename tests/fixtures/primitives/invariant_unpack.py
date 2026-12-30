"""A bound receiver, a tuple of scalars and an enclosing exception handler."""

from collections.abc import Callable


class Value:
    n: int

    def __init__(self, n: int) -> None:
        self.n = n

    def offset(self, item: "Value") -> int:
        if item.n < 0:
            raise ValueError("negative")
        return item.n + self.n


def count(items: list[Value], convert: Callable[[Value], int]) -> tuple[int, int]:
    total = 0
    size = 0
    for x in filter(None, map(convert, items)):
        total += x
        size += 1
    return size, total


def repeat(items: list[Value], convert: Callable[[Value], int], n: int) -> int:
    size = 3
    total = 4
    score = 0
    try:
        for i in range(n):
            size, total = count(items, convert)
            score += size + total + i
    except ValueError:
        print("failed", size, total, score)
    return score + size + total


offset = Value(-2)
for trips in [0, 1, 5]:
    print(repeat([Value(2), Value(10**45)], offset.offset, trips))
    print(repeat([Value(1), Value(-1)], offset.offset, trips))
    print(repeat([], offset.offset, trips))
