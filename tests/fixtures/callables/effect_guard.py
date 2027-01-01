from typing import Callable


def increment(value: int) -> int:
    return value + 1


def make() -> Callable[[int], int]:
    print("once")
    return increment


def consume(factory: Callable[[int], int], n: int) -> int:
    if not callable(factory):
        raise TypeError(f"{factory=!r} is not callable.")
    return factory(n)


if not callable(make()):
    print("unreachable")
print(consume(increment, 4))
