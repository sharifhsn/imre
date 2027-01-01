from collections.abc import Sequence
from typing import Callable, Optional


class Rule(object):
    pass


Handler = Optional[Callable[[Sequence[Rule]], "Backend"]]


class Backend(object):
    def __init__(self, name: str) -> None:
        self.name = name


def make(rules: Sequence[Rule]) -> Backend:
    if len(rules):
        return Backend("full")
    return Backend("none")


def forward(rules: Sequence[Rule]) -> Backend:
    return make(rules)


def invoke(handler: Handler = None) -> str:
    if handler is None:
        return "default"
    a = handler([Rule()])
    b = handler(())
    return a.name + "-" + b.name


print(invoke(), invoke(make), invoke(forward), forward(()).name)
