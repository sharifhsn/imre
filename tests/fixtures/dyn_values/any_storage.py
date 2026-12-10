"""Any and object slots hold any value: parameters, returns, fields and locals."""

from typing import Any


class Node:
    label: str

    def __init__(self, label: str) -> None:
        self.label = label

    def show(self) -> str:
        return "node " + self.label


class Leaf(Node):
    weight: int

    def __init__(self, label: str, weight: int) -> None:
        super().__init__(label)
        self.weight = weight

    def show(self) -> str:
        return "leaf " + self.label + " " + str(self.weight)


class Box:
    content: Any
    note: object

    def __init__(self, content: Any, note: object) -> None:
        self.content = content
        self.note = note


def identity(value: Any) -> Any:
    return value


def keep(value: object) -> object:
    held: object = value
    return held


def show(value: Any) -> str:
    if isinstance(value, Node):
        return value.show()
    if isinstance(value, str):
        return "text " + value
    if isinstance(value, int):
        return "number " + str(value)
    if value is None:
        return "nothing"
    return "unknown"


def pick(flag: int) -> Any:
    if flag == 0:
        return Leaf("a", 2)
    if flag == 1:
        return "word"
    if flag == 2:
        return 12
    return None


def defaulted(value: Any = None, other: object = 5) -> str:
    return show(value) + " / " + show(other)


def as_int(value: Any) -> int:
    number: int = value
    return number + 1


def as_text(value: object) -> str:
    if isinstance(value, str):
        text: str = value
        return text + "!"
    return "?"


leaf = Leaf("x", 9)
same = identity(leaf)
print(same is leaf, keep(leaf) is leaf, identity(None) is None)
print(show(same), show(identity("s")), show(identity(3)), show(identity(None)))
for flag in range(4):
    print(show(pick(flag)))
box = Box(leaf, "note")
print(show(box.content), show(box.note), box.content is leaf)
box.content = 5
box.note = None
print(show(box.content), show(box.note))
box.content = Node("n")
print(show(box.content))
print(defaulted(), defaulted("v"), defaulted(Node("d"), None))
print(as_int(41), as_int(True), as_text("hi"), as_text(1))
first: Any = Leaf("m", 1)
second: object = first
print(first is second, show(first), show(second))
first = "replaced"
print(show(first), first is second)
print(identity(7) == 7, identity("a") == "a", identity(None) is None, identity(1.5) == 1.5)
print(str(identity(12)), str(identity("s")), repr(identity("s")), str(identity(None)), str(identity(2.5)))
