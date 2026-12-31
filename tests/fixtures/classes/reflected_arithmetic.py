"""Ordinary slots specialize over the types of supplied arguments."""


class Point:
    def __init__(self, x: int) -> None:
        self.x = x

    def __add__(self, other):
        return Point(self.x + other.x)

    def __sub__(self, other):
        return self + other * -1

    def __mul__(self, factor):
        return Point(self.x * factor)

    __rmul__ = __mul__

    def __len__(self):
        return self.x


class Scalar:
    def __radd__(self, left: int) -> int:
        return left + 1

    def __rsub__(self, left: int) -> int:
        return left - 1


def number() -> int:
    print("left")
    return 4


def point() -> Point:
    print("right")
    return Point(3)


p = Point(9)
q = Point(2)
print((p + q).x, (p - q).x, (p * 3).x)
print((number() * point()).x)
print(5 + Scalar(), 5 - Scalar())
print(len(p), bool(Point(0)))
