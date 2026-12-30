from math import factorial


def row(width: int, index: int) -> list[int]:
    values = [0] * width
    for j in range(width):
        values[j] = index % factorial(j + 1)
    for j in range(width - 1, -1, -1):
        if values[j] < index:
            values[j] += 1
    return values


def score(width: int, steps: int) -> int:
    best = -1
    for i in range(steps):
        values = row(width, i)
        lo = 0
        hi = width - 1
        while lo < hi:
            values[lo], values[hi] = values[hi], values[lo]
            lo += 1
            hi -= 1
        best = max(values[0] + values[hi], best)
    return best


def lowest(n: int, initial: int, size: int) -> int:
    best = initial
    index = -42
    for index in range(-2, n):
        values = [initial] * size
        values[0] += index
        best = min(best, values[0])
    else:  # noqa: PLW0120 - check range-target publication before the else suite
        print(index)
    return best


def failures(n: int) -> None:
    best = 0
    i = -1
    try:
        for i in range(n):
            values = [i] * 2
            values[1] = 8 // (5 - i)
            best = max(best, values[1])
    except ZeroDivisionError:
        print("zero", best, i)
    print(best)


for width in [1, 2, 3, 5, 8, 21, 65]:
    print(width, score(width, 230))
try:
    print(score(0, 1))
except IndexError:
    print("empty")
print(score(4, 0), score(3, 66000))
for n in [-5, -2, 0, 4, 35]:
    print(lowest(n, -(1 << 62), 3))
    print(lowest(n, 1 << 90, 1))
    print(lowest(n, 10, 65))
for n in [0, 2, 6, 10]:
    failures(n)
