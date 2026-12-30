from __future__ import annotations


class Link:
    __slots__ = ("value", "parent", "other")

    value: int
    parent: Link | None
    other: Link | None

    def __init__(self, value: int):
        self.value = value
        self.parent = None
        self.other = None


def child_only(n: int) -> Link:
    root = Link(n)
    child = Link(n + 1)
    root.other = child
    child.parent = root
    return child


def check() -> None:
    saved = child_only(7)
    for i in range(1250):
        item = child_only(i)
        item.other = item
        if i % 300 == 0:
            print(item.value, item.other is item)
    parent = saved.parent
    if parent is not None:
        print(parent.value, parent.other is saved)
        parent.other = None
        print(parent.other is None)
    saved.parent = saved
    print(saved.parent is saved)


check()
