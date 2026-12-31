from __future__ import annotations

from typing import Union

Part = Union["Header", "Token"]


class Header:
    __slots__ = ("number",)

    number: int

    def __init__(self, number: int):
        self.number = number


class Token:
    __slots__ = ("number",)
    number: int

    def __init__(self, value: str):
        self.number = len(value)


def describe(p: Part) -> str:
    if isinstance(p, Header):
        return "H" + str(p.number)
    return "T" + str(p.number)


print(describe(Header(3)), describe(Token("abc")))
