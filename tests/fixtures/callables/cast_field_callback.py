import typing as t
from typing import cast as identity


class Launcher:
    action: t.Callable[..., t.Any] | None

    def __init__(self, action: t.Callable[..., t.Any] | None):
        self.action = action


def project(n: int) -> int:
    return n + 5


def choose(op: Launcher | t.Callable[..., t.Any]) -> None:
    if isinstance(op, Launcher):
        saved = op
        if saved.action is None:
            raise TypeError("empty")
        else:
            op = identity("t.Callable[..., t.Any]", saved.action)
    print(op.__name__)


choose(Launcher(project))
choose(project)
try:
    choose(Launcher(None))
except TypeError as exc:
    print(exc)
