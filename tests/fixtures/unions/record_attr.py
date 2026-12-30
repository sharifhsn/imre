from __future__ import annotations

from typing import Union

Entry = Union["Token", "Group", "Marker"]


class Token:
    __slots__ = ("prefix", "code")
    prefix: str
    code: int

    def __init__(self, code: int):
        self.code = code
        self.prefix = "token"


class Group:
    __slots__ = ("code", "_prefix")
    code: int
    _prefix: str

    def __init__(self, code: int):
        self.code = code
        self._prefix = "group"

    @property
    def prefix(self) -> str:
        print("getter", self.code)
        return self._prefix

    @prefix.setter
    def prefix(self, value: str) -> None:
        print("setter", self.code)
        if value == "bad":
            raise ValueError("bad prefix")
        self._prefix = value


class Marker:
    __slots__ = ("extra", "code", "prefix")
    extra: int
    code: int
    prefix: str

    def __init__(self, code: int):
        self.extra = 999
        self.prefix = "marker"
        self.code = code


def select(items: list[Entry], i: int) -> Entry:
    print("select", i)
    return items[i]


def text(i: int) -> str:
    print("rhs", i)
    if i < 0:
        raise ValueError("bad index")
    return "λ" + str(i)


def apply(items: list[Entry]) -> None:
    for i in range(len(items)):
        print(items[i].code, items[i].prefix)
        select(items, i).prefix = text(i)
        items[i].code = i + 20
        print(select(items, i).prefix, items[i].code)
    try:
        select(items, 1).prefix = "bad"
    except ValueError as exc:
        print(str(exc), items[1].prefix)
    try:
        select(items, 0).prefix = text(-1)
    except ValueError as exc:
        print(str(exc), items[0].prefix)


def check() -> None:
    last = Marker(7)
    apply([Token(3), Group(5), last])
    print(last.extra, last.code, last.prefix)


check()
