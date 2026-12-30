from __future__ import annotations

from typing import Optional, Union

Entry = Union["Branch", "Leaf"]


class Leaf:
    __slots__ = ("word", "parent")

    word: str
    parent: Optional["Branch"]

    def __init__(self, word: str):
        self.word = word
        self.parent = None


class Branch:
    __slots__ = ("number", "items", "parent", "by_index")

    number: int
    items: list[Entry]
    parent: Branch | None
    by_index: dict[int, Entry | None]

    def __init__(self, number: int):
        self.number = number
        self.items = []
        self.parent = None
        self.by_index = {}


def tree(n: int) -> list[Entry]:
    parent = Branch(n)
    inner = Branch(n + 5)
    token = Leaf("λ" + str(n))
    parent.items.append(inner)
    parent.items.append(token)
    parent.items.append(inner)
    parent.by_index[0] = inner
    parent.by_index[1] = token
    parent.by_index[2] = None
    token.parent = parent
    inner.parent = parent
    return parent.items


def check() -> None:
    saved = tree(11)
    for i in range(1400):
        other = tree(i)
    first = saved[0]
    second = saved[1]
    if isinstance(first, Branch) and isinstance(second, Leaf):
        print(first.number, second.word, saved[2] is first)
        root = second.parent
        assert root is not None
        print(root.number, root.items is saved, first.parent is root)
        print(root.by_index[0] is first, second is root.by_index[1], root.by_index[2] is None)
        root.items.clear()
        print(len(saved), root.by_index[0] is first)


check()
