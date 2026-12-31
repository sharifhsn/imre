from __future__ import annotations


class Unit:
    __slots__ = ("children", "parent", "text")

    children: list[Unit]
    parent: Unit | None
    text: str

    def __init__(self, children: list[Unit], prefix: str | None = None):
        self.parent = None
        self.text = ""
        self.children = list(children)
        for item in self.children:
            assert item.parent is None
            item.parent = self
        if prefix is not None:
            self.prefix = prefix

    @property
    def prefix(self) -> str:
        return self.text

    @prefix.setter
    def prefix(self, text: str) -> None:
        self.text = text


child = Unit([])
node = Unit([child], "x")
print(child.parent is node, node.prefix, repr(child.prefix))
