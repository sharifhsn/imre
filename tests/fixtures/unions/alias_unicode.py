from __future__ import annotations

from typing import Union

Choice = Union["Avis", "Λέξη"]


class Avis:
    __slots__ = ("number",)

    number: int

    def __init__(self, number: int):
        self.number = number


class Λέξη:
    __slots__ = ("value", "width")

    value: str
    width: int

    def __init__(self, value: str):
        self.value = value
        self.width = len(value)


def identify(p: Choice) -> int:
    if isinstance(p, Λέξη):
        return p.width
    return p.number


print(identify(Λέξη("cafe\u0301")), identify(Avis(42)))
