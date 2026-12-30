"""Tagged boundaries, negative values, long carries and evaluation order."""


def isolate(x: int, y: int) -> None:
    print(x & -x, -x & x, x + (x & -x), x - (-x & x))
    print(x & -y, y - (x & -x), y + (x & -x))
    print(x & -(x := y), x)


def advance(x: int, n: int) -> int:
    while 0 < x < n:
        x += x & -x
    return x


def remove(x: int) -> int:
    n = 0
    while x > 0:
        x -= x & -x
        n += 1
    return n


for shift in [0, 1, 3, 31, 60, 61, 62, 63, 64, 65, 127, 258]:
    unit = 1 << shift
    for delta in [-2, -1, 0, 1, 2]:
        value = unit + delta
        isolate(value, 9)
        isolate(-value, -unit)
        print(advance(value, unit * 2), remove(value))
