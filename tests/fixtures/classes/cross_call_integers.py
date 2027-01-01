"""Direct calls, rebinding and aliases must keep arbitrary-precision fields exact."""

from typing import Callable


class Point:
    def __init__(self, x: int, y: int) -> None:
        self.x = x
        self.y = y

    def copy_x(self, other: "Point") -> None:
        self.x = other.x

    def read(self) -> int:
        return self.x * 4 + self.y


class Cell:
    def __init__(self) -> None:
        self.n = 1

    def write(self, n: int) -> None:
        self.n = n

    def add(self, delta: int) -> None:
        self.n += delta


def put(change: Callable[[int], None], n: int) -> None:
    change(n)


def main() -> None:
    positions = [Point(y=i, x=2) for i in range(9)]
    positions[1].copy_x(Point(-2, 4))
    print(positions[1].read(), positions[-1].read())
    item = Cell()
    alias = item
    item.write(2)
    print(alias.n)
    size = 2**100
    put(alias.write, size)
    print(item.n, item.n + 1)
    alias.add(-2 * size)
    print(item.n, 2 * item.n)


main()
