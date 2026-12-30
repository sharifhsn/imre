from typing import Callable


def view(f: Callable[[int], int]) -> None:
    print(f.__name__, f.__qualname__, f.__module__, f.__doc__, f(8))


def emit(n: int, extra: int = 1) -> int:
    "emit a sample"
    return n + extra


def drop(n: int) -> int:
    return n - 1


def relay(f: Callable[[int], int]) -> Callable[[int], int]:
    chosen = f
    return chosen


view(relay(emit))
view(relay(drop))
