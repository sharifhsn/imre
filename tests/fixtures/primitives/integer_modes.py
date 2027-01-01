"""The default is exact. Tests also run these expressions in wrap64 mode."""


class Counter:
    def __init__(self, n: int) -> None:
        self.value = n


def pair(x: int, y: int) -> None:
    print(x + y, x - y, x * y, (x * y + y) // 3)
    print(x, y, x < y, (x + y) < 0, x >> 2)
    cell = Counter(x)
    cell.value *= y
    items = [x]
    items[0] -= y
    x += y
    print(cell.value, items[0], x)


def run() -> None:
    values = [
        -170141183460469231731687303715884105731,
        -9223372036854775808,
        -4611686018427387905,
        -1,
        0,
        1,
        4611686018427387903,
        4611686018427387904,
        9223372036854775807,
        170141183460469231731687303715884105735,
    ]
    for x in values:
        for y in values:
            pair(x, y)


run()
