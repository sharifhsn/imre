"""Closed integer literal domains retain Python integer semantics."""

from typing import Literal, TypeAlias

Direction: TypeAlias = Literal[-1, +1]


class Range:
    def __init__(self, low: int) -> None:
        self.low = low

    def step(self, direction: Direction = -1) -> int:
        return self.low + direction


def narrow(i: int) -> Direction:
    if i == -1:
        return i
    if 1 == i:
        return i
    return +1


def widen(i: Direction) -> Literal[-1] | Literal[0, 1]:
    return i


def optional(i: Literal[-1, 0, 1] | None = None) -> int:
    if i is None:
        return 9
    if i:
        return 17 * i
    return 0


def large(i: Literal[-999999999999999999999999, 1000000000000000000000000]) -> int:
    return i + 1


r = Range(5)
print(r.step(), r.step(1), r.step(-1))
for n in [-1, 0, 1, 2]:
    print(widen(narrow(n)), optional(narrow(n)))
print(optional(), optional(-0), optional(0x1), optional(+1))
print(large(-999999999999999999999999), large(1000000000000000000000000))
