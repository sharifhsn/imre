from typing import Any


class Node:
    key: int

    def __init__(self, n: int):
        self.key = n

    def __eq__(self, other: Any) -> bool:
        return isinstance(other, Node) and self.key == other.key

    __hash__: Any = None


class Child(Node):
    pass


def show(item: Node):
    try:
        print(hash(item))
    except TypeError as exc:
        print(str(exc))


show(Node(1))
show(Child(9))
