from typing import Any


class Node:
    key: int

    def __init__(self, n: int):
        self.key = n

    def __eq__(self, other: Any) -> bool:
        return isinstance(other, Node) and self.key == other.key

    __hash__: Any = None


def make(n: int) -> Node:
    print("make", n)
    return Node(n)


try:
    print(hash(make(8)))
except TypeError as exc:
    print(str(exc))
print(make(7).__hash__ is None)
