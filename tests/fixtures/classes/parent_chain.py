"""A persistent chain owns each parent even after the last local is dropped."""

from __future__ import annotations


class Node:
    parent: Node | None
    depth: int

    def __init__(self, parent: Node | None = None) -> None:
        """The link is set before the new receiver can be observed."""
        self.parent = parent
        if parent is None:
            self.depth = 0
        else:
            self.depth = parent.depth + 1

    def root(self) -> Node:
        item = self
        while item.parent is not None:
            parent = item.parent
            if parent is None:
                break
            item = parent
        return item


def chain(size: int) -> Node:
    current = Node()
    for _ in range(size):
        current = Node(current)
    return current


def run() -> None:
    root = Node()
    left = Node(root)
    right = Node(root)
    print(left.parent is right.parent, right.root() is root)
    root.depth = 9
    print(left.root().depth, right.root().depth)
    last = chain(12000)
    print(last.depth, last.root().depth)


run()
