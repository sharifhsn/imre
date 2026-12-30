"""Range bounds that imply an integer exponent even with boxed endpoints."""


def count(n: int, pad=3) -> None:
    base = max(n, pad + 2)
    limit = base + 1
    end = base + pad
    for i in range(pad, limit, 2):
        copies = 2 ** (end - i)
        print(i, copies)


def tail(n: int) -> None:
    limit = n + 1
    for i in range(n - 8, limit):
        coefficient = (-3) ** (n - i)
        print(i, coefficient)


def start(n: int) -> None:
    end = n - 1
    for i in range(n):
        size = 7 ** (end - i)
        print(size)


for width in [-11, 0, 5, 14, 25, 99]:
    count(width)
    start(width)
    tail(width)
tail(1 << 103)
tail(-(1 << 91))
