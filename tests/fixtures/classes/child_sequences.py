"""Private child storage has shared children, never a mutable list alias."""

from __future__ import annotations
from collections.abc import Sequence


class Item:
    def value(self) -> int:
        return 10


class Bundle(Item):
    def __init__(self, items: list[Item]) -> None:
        self.children: Sequence[Item] = [item for item in items]

    def count(self) -> int:
        return len(self.children)

    def first(self) -> Item:
        return self.children[0]

    def show(self) -> None:
        for child in self.children:
            print(child.value())


class Branch:
    def __init__(self, nodes: list[Branch]) -> None:
        self.children: Sequence[Branch] = [child for child in nodes]

    def size(self) -> int:
        return len(self.children)


def run() -> None:
    one = Item()
    items: list[Item] = [one, one]
    first = Bundle(items)
    items.append(first)
    second = Bundle(items)
    print(first.count(), second.count(), second.first() is one)
    second.show()
    print([entry.value() for entry in second.children])
    empty: list[Branch] = []
    root = Branch(empty)
    empty.append(root)
    pair = Branch([root, root])
    print(pair.size(), pair.children[1] is root, root.size())


run()
