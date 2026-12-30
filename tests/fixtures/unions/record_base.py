from __future__ import annotations

from typing import Optional, Union

Child = Union["Group", "Leaf"]


class Base:
    __slots__ = ("tag", "parent")

    tag: int
    parent: Optional["Group"]

    def __new__(cls, *args, **kwargs):
        assert cls is not Base, "no direct Base"
        return object.__new__(cls)

    @property
    def prefix(self) -> str:
        raise NotImplementedError


class Group(Base):
    __slots__ = ("children",)
    children: list[Child]

    def __init__(self, tag: int, items: list[Child]):
        self.tag = tag
        self.parent = None
        self.children = list(items)
        for item in self.children:
            assert item.parent is None, item.tag
            item.parent = self

    @property
    def prefix(self) -> str:
        if not self.children:
            return ""
        return self.children[0].prefix

    @prefix.setter
    def prefix(self, text: str) -> None:
        if self.children:
            self.children[0].prefix = text


class Leaf(Base):
    __slots__ = ("_prefix",)
    _prefix: str

    def __init__(self, tag: int):
        self.parent = None
        self.tag = tag
        self._prefix = " "

    @property
    def prefix(self) -> str:
        return self._prefix

    @prefix.setter
    def prefix(self, text: str) -> None:
        self._prefix = text


def branch() -> Child:
    first = Leaf(5)
    inner = Group(301, [first])
    outer = Group(302, [inner, Leaf(6)])
    outer.prefix = "  "
    return first


def check() -> None:
    child = branch()
    for i in range(600):
        other = branch()
    parent = child.parent
    assert parent is not None
    outer = parent.parent
    assert outer is not None
    print(parent.tag, outer.tag, child is parent.children[0])
    print(outer.children[0] is parent, outer.children[1].tag)
    print(repr(child.prefix), repr(parent.prefix), repr(outer.prefix))
    child.prefix = "changed"
    print(outer.prefix)


check()
