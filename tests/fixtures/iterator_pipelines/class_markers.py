from typing import Any


def observed(n: int) -> type[Any] | tuple[type[Any], ...] | None:
    print(n)
    if n == 0:
        return None
    if n == 1:
        return str
    return tuple(map(type, [1, 2]))


def target() -> type[Any]:
    print("target")
    return str


for i in [0, 1, 2]:
    print(observed(i) is target())
    print(target() is not observed(i))
