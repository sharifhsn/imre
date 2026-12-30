from __future__ import annotations


class Child:
    __slots__ = ("parent", "value")

    parent: Parent | None
    value: str

    def __init__(self, value: str):
        self.parent = None
        self.value = value


class Parent:
    __slots__ = ("children", "prev", "following")

    children: list[Child]
    prev: dict[int, Child | None] | None
    following: dict[int, Child | None] | None

    def __init__(self, children: list[Child]):
        self.children = list(children)
        for child in self.children:
            assert child.parent is None, child.value
            child.parent = self
        self.reset()

    def reset(self) -> None:
        self.prev: dict[int, Child | None] | None = None
        self.following: dict[int, Child | None] | None = None


def observe(parent: Parent) -> None:
    print(hasattr(parent, "prev"))
    match parent:
        case Parent(prev=None):
            print("present")
        case _:
            print("absent")


def exercise() -> None:
    child = Child("bad")
    try:
        Parent([child, child])
    except AssertionError:
        saved = child.parent
        if saved is not None:
            observe(saved)
            saved.prev = None
            observe(saved)
    observe(Parent([]))


exercise()
