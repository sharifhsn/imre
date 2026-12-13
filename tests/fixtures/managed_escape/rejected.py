# Every list of tuples and tuple producer here escapes or is outside the
# accepted shapes, so the escape pass must leave all of them unchanged.


class Point:
    x: int
    y: int

    def __init__(self, x: int, y: int) -> None:
        self.x = x
        self.y = y


def returned(n: int) -> list[tuple[str, int]]:
    # The list itself is returned: escapes to the caller.
    return [(str(i), i) for i in range(n)]


class Box:
    items: list[tuple[str, int]]

    def __init__(self, items: list[tuple[str, int]]) -> None:
        self.items = items


def passed(n: int) -> int:
    # The callee stores the list in a field: no column clone is possible.
    pairs: list[tuple[str, int]] = [(str(i), i * 2) for i in range(n)]
    box = Box(pairs)
    total = 0
    for name, value in box.items:
        total += len(name) + value
    return total


def sorted_in_place(n: int) -> int:
    # sort() is not an accepted occurrence.
    pairs: list[tuple[int, int]] = [(n - i, i) for i in range(n)]
    pairs.sort()
    first, second = pairs[0]
    return first * 10 + second


def stored(n: int, sink: list[tuple[str, int]]) -> int:
    # A read tuple is stored elsewhere: it escapes, so the family is rejected.
    pairs: list[tuple[str, int]] = [(str(i), i) for i in range(n)]
    item = pairs[0]
    sink.append(item)
    return len(pairs)


def guarded(n: int) -> tuple[int, int]:
    # finally runs after the returned tuple is formed: no return slots.
    try:
        return n, n + 1
    finally:
        print(f"finally {n}")


def record(n: int) -> tuple[Point, int]:
    # A class field is not a plain value type: no return slots.
    return Point(n, n + 1), n


def forwarded(n: int) -> tuple[int, int]:
    # Not every return is a tuple display.
    pair = (n, n * 3)
    return pair


def main() -> None:
    sink: list[tuple[str, int]] = []
    total = len(returned(4)) + passed(5) + sorted_in_place(4) + stored(3, sink)
    a, b = guarded(2)
    p, c = record(3)
    f, g = forwarded(4)
    total += a + b + p.x + p.y + c + f + g + len(sink)
    print(f"{total} {sink[0][0]} {sink[0][1]}")


main()
