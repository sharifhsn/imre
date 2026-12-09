from typing import Callable


def deprecated(name: str, fn: Callable[[int], int]) -> Callable[[int], int]:
    def inner(value: int) -> int:
        print(f"{name} is deprecated")
        return fn(value)

    return inner


def modern(value: int) -> int:
    return value * 10


def legacy(value: int) -> int:
    return value + 1


first = legacy(1)
legacy = deprecated("legacy", legacy)
second = legacy(1)
print(first, second)


def use(value: int) -> int:
    return legacy(value) + modern(value)
