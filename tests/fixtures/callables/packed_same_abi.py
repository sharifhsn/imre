from typing import Callable, Any


def scale(n: int, size: int = 3, *, bump: int = 7) -> int:
    return n * size + bump


def slant(n: int, factor: int = 3, *, offset: int = 9) -> int:
    return n * factor + offset


def relay(fn: Callable[..., Any], /, *a: int, **kw: int) -> Any:
    return fn(*a, **kw)


print(relay(scale, 4))
print(relay(scale, 5, 7))
print(relay(scale, size=6, n=3))
print(relay(scale, 5, bump=2, size=4))
print(relay(slant, n=7, factor=8))
try:
    print(relay(slant, 3, size=5))
except TypeError as exc:
    print(type(exc).__name__, str(exc))
