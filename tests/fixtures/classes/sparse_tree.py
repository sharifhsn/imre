from __future__ import annotations


class Tree:
    def __init__(self, value: int) -> None:
        self.value = value
        self.parent: Tree | None = None
        self.children: list[Tree | None] = [None for i in range(3)]

    def fill(self, index: int, value: int) -> None:
        child = Tree(value)
        self.children[index] = child
        child.parent = self

    def total(self) -> int:
        n = self.value
        for child in self.children:
            if child is not None:
                n += child.value
        return n


def run() -> None:
    root = Tree(1)
    root.fill(0, 5)
    root.fill(2, 17)
    held = root.children
    print(root.total(), held[1] is None)
    for i in range(1400):
        root = Tree(i)
        root.fill(1, i + 1)
    child = held[2]
    if child is not None:
        parent = child.parent
        if parent is not None:
            print(parent.total(), root.total(), parent.children is held)


run()
