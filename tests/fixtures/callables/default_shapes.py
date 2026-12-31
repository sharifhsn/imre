from typing import Callable


def value(x: int = 3, /, y: int = 4) -> int:
    return 10 * x + y


def keyword(x: int, *, n: int = 5) -> int:
    return x + n


def zero(f: Callable[[], int]) -> int:
    return f()


def one(f: Callable[[int], int]) -> int:
    return f(2)


def two(f: Callable[[int, int], int]) -> int:
    return f(7, 9)


print(zero(value), one(value), two(value))
print(one(keyword), keyword(3, n=8))
