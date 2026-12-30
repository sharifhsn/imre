from typing import Any


class Node:
    key: int

    def __init__(self, n: int):
        self.key = n

    def __eq__(self, other: Any) -> bool:
        return isinstance(other, Node) and self.key == other.key

    __hash__: None = None


a = Node(11)
b = Node(11)
c = Node(7)
print(a == b, b != c, a == c)
print(Node.__hash__ is None, a.__hash__ is None)
try:
    print(hash(a))
except TypeError as exc:
    print(str(exc))
