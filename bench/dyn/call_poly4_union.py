"""Four classes share a method; receivers rotate.

Stage 4 dispatch benchmark (call_poly4, variant: union); see notes/stage4-5-plan.md
section 7.2. Usage: call_poly4_union.py [iterations]. Prints one checksum line, identical across
the variants of a benchmark and under CPython.
"""

import sys


N = int(sys.argv[1]) if len(sys.argv) > 1 else 20000000


class Shape0:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 0


class Shape1:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 1


class Shape2:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 2


class Shape3:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self, scale: int) -> int:
        return self.side * scale + 3


def run(shapes: list[Shape0 | Shape1 | Shape2 | Shape3], n: int) -> int:
    total = 0
    for i in range(n):
        total += shapes[i % 4].area(i & 7)
    return total


shapes: list[Shape0 | Shape1 | Shape2 | Shape3] = [Shape0(1), Shape1(2), Shape2(3), Shape3(4)]
print(run(shapes, N))
