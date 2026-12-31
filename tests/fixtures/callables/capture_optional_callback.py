from typing import Callable


def scale(n: int) -> int:
    return n * 2


def add(n: int) -> int:
    return n + 3


def bind(callback: Callable[[int], int] | None) -> Callable[[int], int]:
    if callback is None:
        callback = scale

    def run(n: int) -> int:
        return callback(n)

    return run


a = bind(None)
b = bind(add)
print(a(9), b(9), a(10))
