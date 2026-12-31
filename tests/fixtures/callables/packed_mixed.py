from typing import Callable, Any


def scale(n: int, size: int = 3, *, bump: int = 7) -> int:
    return n * size + bump


def run() -> str:
    return "ready"


def show(n: int = 6) -> str:
    return "v=" + str(n)


def count(*v: int, **options: int) -> int:
    return len(v) + 3 * len(options)


def relay(fn: Callable[..., Any], /, *a: int, **kw: int) -> Any:
    return fn(*a, **kw)


print(relay(scale, 4))
print(relay(scale, 5, 7))
print(relay(scale, size=6, n=3))
print(relay(scale, 5, bump=2, size=4))
print(relay(show, 3), relay(show), relay(run))
print(relay(count, 4, 5, 6, flag=3, item=5))
