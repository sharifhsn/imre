"""A decorator result can be a different callable or an ordinary value."""

from typing import Callable


def replacement(x: int) -> int:
    print("replacement")
    return x * 2


def apply_inner(f: Callable[[int], int]) -> Callable[[int], int]:
    print("apply inner", f(6))
    return replacement


def apply_outer(f: Callable[[int], int]) -> Callable[[int], int]:
    print("apply outer", f(7))
    return f


def factory(name: str) -> Callable[[Callable[[int], int]], Callable[[int], int]]:
    print("factory", name)
    if name == "outer":
        return apply_outer
    return apply_inner


def finish(f: Callable[[], int]) -> int:
    print("finish")
    return f() + 2


@factory("outer")
@factory("inner")
def example(x: int) -> int:
    print("original")
    return x + 1


@finish
def answer() -> int:
    return 40


print("after")
print(example(12), answer)
