from __future__ import annotations


class Branch:
    def __init__(self, value: int) -> None:
        self.value = value
        self.parent = None
        self.latest = None
        self.children = [None for i in range(3)]

    def fill(self, index: int, value: int) -> None:
        child = Branch(value)
        self.children[index] = child
        child.parent = self
        self.latest = self.pick()

    def pick(self) -> Branch | None:
        result: Branch | None = None
        for item in self.children:
            if item is not None:
                result = item
        return result

    def total(self) -> int:
        n = self.value
        for child in self.children:
            if child is not None:
                n += child.value
        return n


def run() -> None:
    root = Branch(1)
    root.fill(0, 5)
    root.fill(2, 17)
    held = root.children
    print(root.total(), held[1] is None, root.latest is held[2])
    for i in range(1400):
        root = Branch(i)
        root.fill(1, i + 1)
    child = held[2]
    if child is not None:
        parent = child.parent
        if parent is not None:
            print(parent.total(), root.total(), parent.children is held)


run()
