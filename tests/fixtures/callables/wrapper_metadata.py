from collections.abc import Callable
from functools import update_wrapper, wraps

Unary = Callable[[int], int]


def twice(x: int) -> int:
    """Original documentation."""
    return x * 2


def other(x: int) -> int:
    return -x


def make(target: Unary) -> Unary:
    @wraps(target)
    def proxy(x: int) -> int:
        """Before copying."""
        return target(x) + 1

    return proxy


def run() -> None:
    a = make(twice)
    b = make(other)
    print(a(3), a.__name__, a.__qualname__, a.__doc__, a.__wrapped__ is twice)
    print(b(3), b.__name__, b.__doc__, b.__wrapped__ is other)
    a.__wrapped__ = other
    print(a(4), a.__wrapped__(4), a.__name__, a.__doc__)
    print(update_wrapper(a, other) is a, a(4), a.__name__, a.__doc__)
    print(update_wrapper(a, twice, assigned=()) is a, a.__name__, a.__wrapped__ is twice)
    print(update_wrapper(a, twice, updated=()) is a, a.__name__, a.__doc__)


run()
