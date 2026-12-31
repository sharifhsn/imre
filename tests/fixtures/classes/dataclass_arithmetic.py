from __future__ import annotations

from dataclasses import dataclass


@dataclass(frozen=True)
class Amount:
    value: int

    def __add__(self, other: Amount) -> Amount:
        return Amount(self.value + other.value)


def combine(a: Amount, b: Amount) -> None:
    original = a
    added = a + b
    a += b
    print(original.value, added.value, added == a, original is a)


combine(Amount(12), Amount(30))
combine(Amount(1 << 130), Amount(-3))
