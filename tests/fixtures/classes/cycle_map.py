from __future__ import annotations


class Index:
    __slots__ = ("value", "parent", "table")

    value: int
    parent: Index | None
    table: dict[int, Index | None] | None

    def __init__(self, value: int):
        self.value = value
        self.parent = None
        self.table = None


def linked(n: int) -> dict[int, Index | None]:
    parent = Index(n)
    child = Index(n + 1)
    table: dict[int, Index | None] = {1: child, 2: child, 3: None}
    parent.table = table
    child.parent = parent
    return table


def check() -> None:
    table = linked(97)
    for i in range(1400):
        unused = linked(i)
    child = table[1]
    if child is not None:
        parent = child.parent
        if parent is not None:
            print(parent.value, parent.table is table)
            print(child is table[2], table[3] is None)
            table[2] = None
            parent.table = None
            print(parent.value, child.value, len(table))


check()
