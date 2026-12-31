"""Repeated references pull from one iterator in order, including on failure."""
import itertools
from itertools import repeat as copies


def width(n: int) -> int:
    print("width", n)
    return n


def run() -> None:
    values = ["α", "two", "🍂", "four", "last"]
    for size in [-2, 0, 1, 2, 3, 8]:
        shared = iter(values)
        groups = list(zip(*copies(shared, width(size)), strict=False))
        print(size, groups)
        print(next(shared, "stop"))
    for size in [1, 2, 3, 7]:
        other = iter(range(5))
        try:
            for row in zip(*itertools.repeat(other, size), strict=True):
                print(row)
        except ValueError as exc:
            print(str(exc))
        print(next(other, -1))
    cursor = iter(values)
    for part in zip(*copies(cursor, 2)):
        print(part)
        break
    print(next(cursor))
    print(list(zip(*copies(iter("café!"), 2))))
    print(list(zip(*copies(iter((2 ** 76, 7, 8)), 2))))
    try:
        print(list(zip(*copies(iter(values), 2 ** 100))))
    except OverflowError as exc:
        print(str(exc))
    mutable = [1, 2]
    it = iter(mutable)
    print(next(it))
    mutable.append(3)
    print(list(it))
    print(list(itertools.batched([1, 2, 3], 2)))
    try:
        print(list(itertools.batched([1, 2, 3], 2, strict=True)))
    except ValueError as exc:
        print(str(exc))


run()
