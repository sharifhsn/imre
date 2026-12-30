from typing import Any


class Base:
    n: int

    def __init__(self, n: int) -> None:
        self.n = n

    def __eq__(self, other: Any) -> bool:
        """Compare matching classes only."""
        if self.__class__ is not other.__class__:
            return NotImplemented
        return self.compare(other)

    def compare(self, other: "Base") -> bool:
        print("base", self.n, other.n)
        return self.n == other.n


class Node(Base):
    def compare(self, other: Base) -> bool:
        print("node", self.n, other.n)
        return self.n == other.n


class Leaf(Base):
    pass


def make(item: Base) -> Base:
    print("make", item.n)
    return item


def run(x: Base, y: Base) -> None:
    print(make(x) == make(y), x != y)


run(Base(1), Base(1))
run(Node(2), Node(3))
run(Node(4), Leaf(4))
run(Leaf(5), Node(5))
run(Base(6), Leaf(6))
run(Leaf(7), Leaf(7))
item = Node(8)
run(item, item)
print(Node(9) == Leaf(9))
print(Node(10) != Node(11))
