"""Aliased reads, failed operands and resized integer arrays."""


def combine(dst: list[int], src: list[int], i: int, j: int, n: int) -> None:
    while n > 0:
        dst[i] ^= src[j]
        dst[j] |= src[i]
        dst[i] &= src[j]
        dst[j] -= src[i]
        dst[i] += src[j]
        dst[j] *= src[i]
        n -= 1


def private(value: int, at: int) -> list[int]:
    data = [value, -value, 7]
    data[at] |= data[0]
    data[-1] *= data[at]
    data[0] ^= data[at]
    return data


def fallible(data: list[int], at: int, divisor: int) -> None:
    remaining = 2
    while remaining > 0:
        data[at] ^= data[0] // divisor
        remaining -= 1
        divisor -= 1


def grow(items: list[int]) -> int:
    items.append(3)
    return len(items)


def resize(items: list[int], other: list[int], n: int) -> None:
    while n > 0:
        items[-1] ^= grow(other)
        n -= 1


def exercise(value: int) -> None:
    for i in [0, 1, -1, -2, 2, -3, 1 << 96, -(1 << 96)]:
        for j in [0, 1, -1, -2, 3]:
            for alias in [False, True]:
                dst = [value, 1 - value]
                src = dst if alias else [~value, 7]
                try:
                    combine(dst, src, i, j, 2)
                except IndexError as exc:
                    print(str(exc))
                print(dst, src)
        for divisor in [0, 1, 2]:
            data = [value, -value]
            try:
                fallible(data, i, divisor)
            except IndexError as exc:
                print(str(exc))
            except ZeroDivisionError as exc:
                print(str(exc))
            print(data)
    for at in [0, -1, 1]:
        print(private(value, at))
    items = [value]
    resize(items, items, 40)
    print(items)


for v in [0, 1, -9, (1 << 62) - 1, -(1 << 101), (1 << 138) + 5]:
    exercise(v)
