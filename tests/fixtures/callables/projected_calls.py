"""Recursive calls whose other tuple fields, effects or wide values may matter."""


def expand(n: int) -> int:
    if n <= 0:
        return 5
    return expand(n - 1) + expand(n - 1) + 1


def projected(row: tuple[int, int]) -> int:
    _key, depth = row
    return expand(depth)


def both(row: tuple[int, int]) -> int:
    x, y = row
    return expand(y) + x


def report(n: int) -> int:
    print("report", n)
    return expand(n)


def visible(row: tuple[int, int]) -> int:
    _key, size = row
    return report(size)


def check(n: int) -> int:
    if n < 0:
        raise ValueError("negative")
    if n >= 50:
        return n * n
    return expand(n)


def raising(row: tuple[int, int]) -> int:
    depth, _key = row
    return check(depth)


def work(width: int) -> None:
    items: list[tuple[int, int]] = []
    for i in range(width):
        items.append((i, i // 7))
    print(sum(map(projected, items)))
    print(sum(map(both, items)))
    print(sum(map(visible, items)))
    large = 1 << 114
    for val in [3, -1, -1, 4, 4, large, large, 63, 63, 4, 4]:
        try:
            print(raising((val, 11)))
        except ValueError as exc:
            print("caught", str(exc))


print(projected((5, 3)))
for count in [0, 1, 14, 60]:
    work(count)


def later(n: int) -> int:
    if n == 0:
        return 2
    answer = later(n - 1)
    print("done", n)
    return answer + n


def after_recursion(row: tuple[int, int]) -> int:
    _serial, level = row
    return later(level)


def changing(row: tuple[int, int]) -> int:
    a, b = row
    if b:
        return expand(b)
    return expand(a)


def wide(n: int) -> int:
    if n <= 0:
        return 1
    return wide(n - 1) * 8


def large_output(row: tuple[int, int]) -> int:
    x, _y = row
    return wide(x)


def repeat(span: int) -> None:
    pairs = [(1, 2), (2, 2), (1, 0), (2, 0)]
    print(sum(map(after_recursion, pairs)))
    print(sum(map(changing, pairs)))
    for idx in range(span):
        print(large_output((27, idx)))


repeat(6)
