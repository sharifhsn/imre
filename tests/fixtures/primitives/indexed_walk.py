"""Resume an indexed word loop at a heap integer, overflow or bad index."""


class End:
    def __init__(self, n: int) -> None:
        self.n = n

    def visit(self, cells: list[int], i: int, amount: int) -> int:
        while i <= self.n:
            cells[i] += amount
            i += i & -i
        return i


def read(cells: list[int], i: int, initial: int) -> int:
    total = initial
    while i > 0:
        total += cells[i]
        i -= i & -i
    return total + i


def reverse(cells: list[int], i: int, stop: int, amount: int) -> int:
    while i >= stop:
        cells[i] += amount
        i -= 3
    return i


def stride(cells: list[int], i: int, stop: int) -> int:
    result = -1
    while i < stop:
        result = cells[i] + result
        i += 2
    else:  # noqa: PLW0120
        return result + i


def changes(cells: list[int], i: int, stop: int) -> int:
    while i < stop:
        stop += cells[i]
        i += 1
    return stop


def positions(cells: list[int], i: int, stop: int) -> int:
    while i < stop:
        cells[i] += i
        i += 2
    return i


big = 1 << 103
high = (1 << 62) - 1
for n in [1, 7, 17]:
    for value in [0, -2, high, -high - 1, big, -big]:
        numbers = [2] * (n + 1)
        numbers[n // 2] = value
        alias = numbers
        print(read(numbers, n, high - 2), stride(numbers, 0, n))
        print(End(n).visit(numbers, 1, 4), alias)
        print(End(n).visit(numbers, 2, value), alias)
        print(reverse(alias, n, 0, -1), numbers)
        print(reverse(alias, n, -1, 1), numbers)
        print(stride(numbers, -1, n), positions(numbers, 1, n), numbers)
        print(End(-1).visit(alias, big, 2), reverse(alias, 0, big, 3))
        print(changes([-1] * n, 0, n))
items = [4, 0, high - 1, 2, big, 5, 1, 3]
try:
    print(End(10).visit(items, 1, 7))
except IndexError:
    print("update", items)
try:
    print(read(items, 10, 0))
except IndexError:
    print("read", items)
try:
    print(stride(items, -10, 4))
except IndexError:
    print("negative", items)
