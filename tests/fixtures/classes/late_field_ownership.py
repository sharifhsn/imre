"""Publish a method field only after the RHS finishes, retaining aliases."""
from __future__ import annotations


class Node:
    def __init__(self, number: int):
        self.number = number

    def connect(self) -> None:
        self.parent = self
        self.value = self.number

    def update(self, node: Node, divisor: int) -> None:
        self.value = node.number // divisor
        self.parent = node

    def read(self) -> int:
        try:
            return self.parent.value
        except AttributeError:
            return -1


def check() -> None:
    a = Node(12)
    b = Node(18)
    print(a.read(), b.read())
    try:
        a.update(b, 0)
    except ZeroDivisionError:
        print(hasattr(a, "value"), hasattr(a, "parent"))
    a.connect()
    b.connect()
    a.update(b, 3)
    print(a.value, a.read(), a.parent is b)
    try:
        a.update(a, 0)
    except ZeroDivisionError:
        print(a.value, a.parent is b)
    a.parent = a.parent
    print(a.read())
    b.parent = a
    print(a.read(), b.read())


check()
