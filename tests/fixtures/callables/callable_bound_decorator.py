from __future__ import annotations

import collections.abc as cabc
import typing as t

F = t.TypeVar("F", bound="cabc.Callable[..., t.Any]")


def decorating() -> t.Callable[[F], F]:
    def decorate(fn: F) -> F:
        print("saved")
        return fn

    return decorate


def f(n: int) -> int:
    return 3 * n


def apply(fn: F) -> int:
    action: t.Callable[[int], int] = fn
    return action(9)


deco = decorating()
print(apply(deco(f)))
