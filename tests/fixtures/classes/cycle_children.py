from __future__ import annotations


class Node:
    __slots__ = ("value", "parent", "children")

    value: str
    parent: Node | None
    children: list[Node]

    def __init__(self, value: str):
        self.value = value
        self.parent = None
        self.children = []


def linked(text: str) -> list[Node]:
    root = Node(text)
    child = Node("child")
    root.children.append(child)
    root.children.append(child)
    child.parent = root
    return root.children


def check() -> None:
    children = linked("outside")
    for i in range(1200):
        unused = linked(str(i))
    retained = children[0].parent
    if retained is not None:
        print(retained.value, retained.children is children)
        print(len(children), children[0] is children[1])
        retained.children = []
        print(len(children), len(retained.children))
    children[0].parent = None
    print(children[1].parent is None)


check()
