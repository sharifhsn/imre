from __future__ import annotations

from typing import Union

Part = Union["Header", "Token"]


class Header:
    __slots__ = ("number",)

    number: int

    def __init__(self, number: int):
        self.number = number


class Token:
    __slots__ = ("value", "width")

    value: str
    width: int

    def __init__(self, value: str):
        self.value = value
        self.width = len(value)


def describe(part: Token | Header | None) -> str:
    if part is None:
        return "missing"
    if isinstance(part, Token):
        return part.value + ":" + str(part.width)
    return "#" + str(part.number)


def same(part: Part, token: Token | None) -> bool:
    return part is token


def parts(items: list[Part]) -> None:
    for item in items:
        print(describe(item), isinstance(item, Header), isinstance(item, Token))
    print(items[1] is items[0], items[1] is items[2])


def check() -> None:
    word = Token("café")
    marker = Header(42)
    items: list[Token | Header] = [marker, word, word]
    parts(items)
    print(same(items[0], word), same(items[1], word), same(items[2], None))
    print(word is items[1], marker is not items[0], describe(None))
    parts([word, marker, word])


check()
