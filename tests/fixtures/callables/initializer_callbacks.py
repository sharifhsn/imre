from typing import Callable


def safe(x: int) -> int:
    print("safe", x)
    return x + 1


def early(x: int) -> int:
    print("early", x)
    return late(x)


def apply(x: int, fn: Callable[[int], int]) -> int:
    return fn(x)


def first(a: Callable[[int], int], b: Callable[[int], int]) -> int:
    return a(2)


print(apply(fn=safe, x=1), apply(2, safe))
print(first(b=early, a=safe))


def late(x: int) -> int:
    print("late", x)
    return x + 10


print(apply(7, early))
