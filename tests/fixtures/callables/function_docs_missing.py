from typing import Any, Callable


def view(f: Callable[..., Any]) -> None:
    print(f.__name__, f.__qualname__, f.__module__, f.__doc__)


def emit(n: int) -> int:
    ""
    return n + 1


def drop(n: int) -> int:
    return n - 1


view(emit)
view(drop)
