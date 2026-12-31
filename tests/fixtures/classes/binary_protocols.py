"""Observe Python ordering, in-place identity and typed equality."""

from __future__ import annotations


class Counter:
    value: int

    def __init__(self, n: int) -> None:
        self.value = n

    def __add__(self, other: Counter) -> Counter:
        print("add", self.value, other.value)
        return Counter(self.value + other.value)

    def __iadd__(self, other: Counter) -> Counter:
        print("iadd", self.value, other.value)
        self.value += other.value
        return self

    def __eq__(self, other: object) -> bool:
        print("equal", self.value)
        return isinstance(other, Counter) and self.value == other.value


class Total:
    value: int

    def __init__(self, n: int) -> None:
        self.value = n

    def __add__(self, amount: int) -> Total:
        return Total(self.value + amount)


def operand(n: int) -> Counter:
    print("operand", n)
    return Counter(n)


def run() -> None:
    added = operand(1) + operand(4)
    alias = added
    added += operand(3)
    print(alias.value, added.value, alias is added)
    print(added == operand(8), added != operand(2))
    print(added == added)
    total = Total(12)
    before = total
    total += 30
    print(total.value, before.value, total is before)


run()
