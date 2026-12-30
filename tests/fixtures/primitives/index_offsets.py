"""Fixed integer list offsets, aliasing and overflowing index diagnostics."""


def transfer(dst: list[int], src: list[int], i: int, n: int) -> None:
    while n > 0:
        dst[1 + i] = src[i - 1]
        dst[i + 2] ^= src[i - 2]
        n -= 1


def inspect(src: list[int], i: int, n: int) -> int:
    total = 0
    while n > 0:
        total += src[i + 3] + src[i - 3]
        n -= 1
    return total


def assign(dst: list[int], i: int, n: int) -> None:
    while n > 0:
        dst[i + 1] = n
        n -= 1


def cancel(dst: list[int], i: int, n: int) -> None:
    while n > 0:
        dst[i + 4611686018427387903] ^= n
        n -= 1


def exercise(i: int, value: int) -> None:
    for alias in [True, False]:
        src = [value, -11, 3, ~value]
        dst = src if alias else [2, -value, value, 5]
        try:
            transfer(dst, src, i, 3)
        except IndexError as exc:
            print(str(exc))
        print(src, dst)
        try:
            print(inspect(src, i, 2))
        except IndexError as exc:
            print(str(exc))
        try:
            assign(dst, i, 2)
        except IndexError as exc:
            print(str(exc))
        print(dst)


for pos in range(-8, 9):
    exercise(pos, 5)
    exercise(pos, 1 << 109)
for bits in [61, 62, 63, 104]:
    for side in [-1, 1]:
        for distance in range(-4, 5):
            exercise(side * (1 << bits) + distance, (1 << 110) + 7)

# A large literal can bring a heap integer back into the list.
items = [100, 200, 300, 400]
for j in [-(1 << 62) - 1, -(1 << 62) - 2, -(1 << 62) - 3]:
    cancel(items, j, 2)
    print(items)
