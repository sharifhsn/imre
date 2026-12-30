from typing import Any, Callable, TypeVar


class Step:
    weight: int

    def __init__(self, weight: int) -> None:
        self.weight = weight

    def __call__(self, n: int) -> int:
        return self.weight + n


Action = Callable[..., Any]
F = TypeVar("F", bound="Action | Step")
R = TypeVar("R", bound="Step | Action")


def run(n: int) -> int:
    return n + 2


def pass_through(f: F) -> F:
    return f


def invoke(item: R) -> int:
    if isinstance(item, Step):
        return item.weight
    action: Callable[[int], int] = item
    return action(10)


def explicit(item: Action | Step) -> Step | Action:
    return item


print(invoke(explicit(pass_through(run))))
print(invoke(explicit(pass_through(Step(5)))))
