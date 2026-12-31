from typing import Callable


class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n


def marked() -> int:
    """Résumé"""
    return 4


def raw() -> int:
    return 2


def decorate(fn: Callable[[], int]) -> Archive:
    record = Archive(fn())
    record.__doc__ = fn.__doc__
    return record


a = decorate(marked)
b = decorate(raw)
print(a.n, a.__doc__, b.n, b.__doc__, Archive.__doc__)
