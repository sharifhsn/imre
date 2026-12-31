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



a = Child(11)
b = Child(11)
c = Child(7)
print(a == b, b != c, a == c)
print(Child.__hash__ is None, a.__hash__ is None)
try:
    print(hash(a))
except TypeError as exc:
    print(str(exc))
