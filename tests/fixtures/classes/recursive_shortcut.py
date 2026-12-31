"""Probe the short path, fallback and partial traversal without committing."""

from __future__ import annotations

import sys


class Node:
    def __init__(self, key: int) -> None:
        self.key = key

    def reset(self) -> None:
        self.edge = self

    def connect(self, other: Node) -> None:
        self.edge = other

    def walk(self, update: bool = False) -> Node:
        child = self.edge
        if child.key != self.key:
            child = child.walk(update)
            if update:
                self.edge = child
        return child


def test(n: int) -> None:
    chain = [Node(i) for i in range(n)]
    for i in range(n - 1):
        chain[i].connect(chain[i + 1])
    first = chain[0]
    last = chain[-1]
    try:
        first.walk(True)
    except AttributeError:
        print("missing", first.edge is chain[1])
    last.reset()
    print(first.walk() is last, first.edge is chain[1])
    print(first.walk(True) is last, first.edge is last, chain[1].edge is last)


def cycle() -> None:
    a, b, c = Node(0), Node(1), Node(2)
    a.connect(b)
    b.connect(c)
    c.connect(a)
    try:
        a.walk(True)
    except RecursionError:
        print("cycle", a.edge is b, b.edge is c, c.edge is a)


def duplicate_key() -> None:
    a, b, c = Node(1), Node(2), Node(1)
    a.connect(b)
    b.connect(c)
    c.connect(a)
    print(a.walk(True) is a, b.edge is a, a.edge is a)


test(2)
test(3)
test(16)
test(17)
test(18)
test(40)
duplicate_key()
sys.setrecursionlimit(45)
cycle()
