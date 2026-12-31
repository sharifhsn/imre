from __future__ import annotations
from typing import TYPE_CHECKING, Callable, TypeVar
from functools import update_wrapper

if TYPE_CHECKING:
    from typing import ParamSpec, Concatenate

    P = ParamSpec("P")

R = TypeVar("R")


class Context:
    def __init__(self, value: int):
        self.value = value


def current() -> Context:
    print("context")
    return Context(4)


def inject(f: Callable[Concatenate[Context, P], R]) -> Callable[P, R]:
    def forward(*args: P.args, **kwargs: P.kwargs) -> R:
        return f(current(), *args, **kwargs)

    return update_wrapper(forward, f)


@inject
def display(c: Context, n: int) -> int:
    return c.value * n


print(display(7))
other = display
print(other(11))
print(display.__wrapped__(Context(3), 9))
