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


def get(values: list[Part]) -> int:
    return values[0].number


print(get([Token("hello")]))
