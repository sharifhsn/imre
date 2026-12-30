from typing import Callable, Any


def scale(n: int, /, size: int = 3, *, bump: int = 7) -> int:
    return n * size + bump


def relay(fn: Callable[..., Any], /, *a: int, **kw: int) -> Any:
    return fn(*a, **kw)


print(relay(scale, 7, bump=3))
try:
    print(relay(scale, n=7))
except TypeError as exc:
    print(type(exc).__name__, str(exc))
