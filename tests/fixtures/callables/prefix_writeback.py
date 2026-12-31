from typing import Callable


def view(f: Callable[[int], int]) -> None:
    f.__name__ = f.__name__ + "_via_short"
    print(f.__name__, f.__qualname__, f.__module__, f.__doc__, f(8))


def emit(n: int, extra: int = 1) -> int:
    "emit a sample"
    return n + extra


def drop(n: int) -> int:
    return n - 1


view(emit)
view(drop)
print(emit.__name__, drop.__name__)
view(emit)
print(emit.__name__, drop.__name__)
