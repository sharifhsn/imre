from __future__ import annotations

from typing import Union

Part = Union["Header", "Token"]


class Header:
    __slots__ = ("number",)

    number: int

    def __init__(self, number: int):
        self.number = number


class Token:
    __slots__ = ("_number",)
    _number: int

    def __init__(self, value: str):
        self._number = len(value)

    @property
    def number(self) -> int:
        print("get")
        return self._number


def process(item: Part) -> None:
    print(item.number)
    try:
        item.number = 2
    except AttributeError as error:
        print(str(error))
    print(item.number)


process(Header(7))
process(Token("abc"))
