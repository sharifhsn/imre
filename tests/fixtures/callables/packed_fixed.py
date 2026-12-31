from typing import Callable, Any


def scale(n: int, size: int = 3, *, bump: int = 7) -> int:
    return n * size + bump


def relay(fn: Callable[..., Any], /, *a: int, **kw: int) -> Any:
    return fn(*a, **kw)


print(relay(scale, 4))
print(relay(scale, 5, 7))
print(relay(scale, size=6, n=3))
print(relay(scale, 5, bump=2, size=4))
