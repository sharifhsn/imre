"""Only stable, read-only queries with a scalar result can skip repeated calls."""


class Point:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value


def different(a: list[Point], b: list[Point]) -> bool:
    return any(x.value != y.value for x, y in zip(a, b, strict=True))


def same(a: list[Point], b: list[Point]) -> bool:
    return all(x.value == y.value for x, y in zip(a, b, strict=True))


def newest(a: list[Point], b: list[Point]) -> int | None:
    for x, y in zip(reversed(a), reversed(b), strict=True):
        if x.value != y.value:
            return x.value
    return None


def query(mode: str, a: list[Point], b: list[Point], n: int) -> int:
    result = 0
    if mode == "last":
        value: int | None = None
        for _ in range(n):
            value = newest(a, b)
            if value is not None:
                result += value
        print(value)
    else:
        flag = False
        for _ in range(n):
            if mode == "same":
                flag = same(a, b)
            else:
                flag = different(a, b)
            if flag:
                result += 1
        print(flag)
    return result


def changing(a: list[Point], b: list[Point], alias: Point) -> int:
    total = 0
    for i in range(5):
        flag = different(a, b)
        if flag:
            total += i
        alias.value += 1
    return total


def observe(points: list[Point]) -> int:
    points[0].value += 1
    return points[0].value


def side_effect(points: list[Point]) -> int:
    total = 0
    for _ in range(4):
        x = observe(points)
        total += x
    return total


rows = [Point(2), Point(10**40)]
for count in [-1, 0, 1, 4]:
    for mode in ["last", "same", "different"]:
        print(mode, count, query(mode, rows, rows, count))
        print(query(mode, rows, [Point(0), Point(3)], count))
        try:
            print(query(mode, rows, [Point(2)], count))
        except ValueError:
            print("length mismatch")
print(changing(rows, [Point(3), Point(10**40)], rows[0]))
print(side_effect(rows), rows[0].value)
