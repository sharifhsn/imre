"""Membership uses a user-defined __contains__ or, for a list, __eq__."""


class Point:
    def __init__(self, x: int, y: int) -> None:
        self.x = x
        self.y = y

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, Point):
            return NotImplemented
        return self.x == other.x and self.y == other.y

    def __hash__(self) -> int:
        return hash((self.x, self.y))


class Span:
    def __init__(self, low: int, high: int) -> None:
        self.low = low
        self.high = high

    def __contains__(self, value: int) -> bool:
        return self.low <= value < self.high

    def __len__(self) -> int:
        return self.high - self.low


def main() -> None:
    points = [Point(1, 2), Point(3, 4)]
    print(Point(1, 2) in points)
    print(Point(3, 4) in points)
    print(Point(4, 3) in points)
    print(Point(4, 3) not in points)
    first = points[0]
    print(first in points)
    empty: list[Point] = []
    print(Point(1, 2) in empty)

    span = Span(2, 5)
    print(2 in span, 4 in span, 5 in span, 1 not in span)
    print(len(span), bool(span), bool(Span(3, 3)))
    if Span(1, 1):
        print("non-empty")
    else:
        print("empty")


main()
