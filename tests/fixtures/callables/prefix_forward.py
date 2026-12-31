from typing import Any, Callable


def view(f: Callable[[int], int]) -> None:
    print(f.__name__, f.__qualname__, f.__module__, f.__doc__, f(8))


def emit(n: int, extra: int = 1) -> int:
    "emit a sample"
    return n + extra


def drop(n: int) -> int:
    return n - 1


def identity(f: Callable[..., Any]) -> None:
    print(f.__name__, f.__qualname__, f.__doc__)


def pass_on(f: Callable[[int], int]) -> None:
    identity(f)


pass_on(emit)
pass_on(drop)
