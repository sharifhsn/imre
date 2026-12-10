"""A module value holding a callable is rebound at module level and through global."""

from typing import Callable


def double(value: int) -> int:
    return value * 2


def triple(value: int) -> int:
    return value * 3


def offset(by: int) -> Callable[[int], int]:
    def add(value: int) -> int:
        return value + by

    return add


current: Callable[[int], int] = double
print(current(5))
current = triple
print(current(5))
current = offset(100)
print(current(5))


def legacy(value: int) -> int:
    return value + 1


print(legacy(1))
legacy = offset(10)
print(legacy(1))
legacy = offset(20)


def swap(replacement: Callable[[int], int]) -> None:
    global current
    current = replacement


def apply(value: int) -> int:
    return current(value)


def main() -> None:
    print(apply(1))
    swap(double)
    print(apply(1), current(2))
    swap(offset(-1))
    print(apply(1))
    print(legacy(1))


main()
