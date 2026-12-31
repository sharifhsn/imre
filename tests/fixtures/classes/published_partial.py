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


def partial(occupied: bool) -> Child:
    child = Child("first")
    other = child
    if occupied:
        other = Child("used")
        Parent([other])
    try:
        Parent([child, other])
    except AssertionError as exc:
        print(str(exc))
    return child


def read(child: Child) -> None:
    parent = child.parent
    assert parent is not None
    print(parent.children[0] is child, parent.children[1].parent is parent)
    try:
        print(parent.prev is None)
    except AttributeError as missing:
        print(str(missing))
    parent.prev = None
    print(parent.prev is None)
    try:
        print(parent.following is None)
    except AttributeError as missing:
        print(str(missing))
    parent.reset()
    print(parent.prev is None, parent.following is None)


saved = partial(False)
read(partial(True))
read(saved)
pair = Parent([Child("a"), Child("b")])
print(pair.prev is None, pair.following is None)
print(pair.children[1].parent is pair)
print(len(Parent([]).children))
