from typing import Callable


def view(f: Callable[[int], int]) -> None:
    print(f.__name__, f.__qualname__, f.__module__, f.__doc__, f(8))


def emit(n: int, extra: int = 1, step: int = 5) -> int:
    "emit a sample"
    return n + extra * step


def drop(n: int) -> int:
    return n - 1


def second(f: Callable[[int, int], int]) -> None:
    print(f.__name__, f.__doc__, f(4, 3))


view(emit)
second(emit)
view(drop)
second(emit)
print(emit(2, 3, 4))
