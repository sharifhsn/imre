from math import factorial


def scan(width: int, start: int, stop: int, pos: int, seed: int, times: int) -> int:
    best = -(1 << 62)
    for k in range(times):
        a = [k] * width
        a[pos] = seed
        j = -20
        for j in range(start, stop):
            if a[j] <= a[pos]:
                a[pos] += 3
        best = max(best, a[pos] + j)
    return best


def descending(
    width: int, start: int, stop: int, pos: int, seed: int, times: int
) -> int:
    best = 1 << 61
    for k in range(times):
        a = [k] * width
        a[pos] = seed
        j = 99
        for j in range(start, stop, -1):
            if a[pos] <= a[j]:
                a[pos] += -2
        best = min(a[pos] - j, best)
    return best


def remainder(n: int, start: int, count: int) -> int:
    best = -(1 << 62)
    for index in range(count):
        a = [start] * 2
        x = start + index
        d = factorial(n)
        a[0] = x // d
        a[1] = x % d
        best = max(a[0] - a[1], best)
    return best


def replaced(n: int, count: int) -> int:
    best = 0
    for index in range(count):
        a = [0] * 2
        d = factorial(n)
        a[0] = index % d
        if index > 3:
            d = 2
        a[1] = index // d
        best = max(best, a[0] + a[1])
    return best


top = (1 << 62) - 1
for width in [2, 7, 64, 65]:
    for pos in [-1, 0, 1, width - 1]:
        for seed in [-1, 0, 2, 9, top - 2, -top]:
            print(scan(width, 0, width - 1, pos, seed, 5))
            print(descending(width, width - 1, 0, pos, seed, 5))
            print(scan(width, 1, 1, pos, seed, 2))
            print(descending(width, -1, 0, pos, seed, 2))
            print(scan(width, -2, 0, pos, seed, 2))
for n in range(22):
    d = factorial(n)
    for x in [-1, 0, d - 1, d, top, top - 30, top // d * d - 1]:
        print(n, x, remainder(n, x, 1), remainder(n, x, 17))
    print(replaced(n, 17))
try:
    print(scan(4, 1, 8, 0, 1, 5))
except IndexError:
    print("later read")
try:
    print(remainder(-1, 0, 3))
except ValueError:
    print("negative")
