"""A plain callback may be stored before its exact signature is known."""

from typing import Any, Callable


def increment(x: int) -> int:
    return x + 1


def double(x: int) -> int:
    return x * 2


def apply(target: Callable[..., Any], x: int) -> int:
    fn: Callable[[int], int] = target
    return fn(x)


class Registration:
    callback: Callable[..., Any] | None

    def __init__(self, fn: Callable[..., Any] | None = None) -> None:
        self.callback = fn

    def invoke(self, x: int) -> int:
        value = self.callback
        if value is None:
            return -1
        return apply(value, x)


def run() -> None:
    first = Registration()
    print(first.invoke(10))
    first.callback = increment
    second = Registration(first.callback)
    print(first.invoke(4), second.invoke(4))
    first.callback = double
    print(first.invoke(8), second.invoke(8))
    second.callback = None
    print(first.invoke(5), second.invoke(5))
    exact: Callable[[int], int] = double
    print(apply(exact, 12))


run()
