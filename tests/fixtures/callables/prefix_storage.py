from typing import Callable


def view(f: Callable[[int], int]) -> None:
    print(f.__name__, f.__qualname__, f.__module__, f.__doc__, f(8))


def emit(n: int, extra: int = 1) -> int:
    "emit a sample"
    return n + extra


def drop(n: int) -> int:
    return n - 1


def gather(fs: list[Callable[[int], int]]) -> None:
    for f in fs:
        view(f)


fs: list[Callable[[int], int]] = [emit, drop, emit]
gather(fs)
