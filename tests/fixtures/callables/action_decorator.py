from typing import Any, Callable, TypeVar


class Step:
    weight: int

    def __init__(self, weight: int) -> None:
        self.weight = weight


Action = Callable[..., Any]
F = TypeVar("F", bound="Action | Step")


def run(n: int) -> int:
    return n + 2


def make() -> Callable[[F], F]:
    def wrap(f: F) -> F:
        if isinstance(f, Step):
            print("step", f.weight)
        else:
            print("action")
        return f

    return wrap


def invoke(item: F) -> int:
    if isinstance(item, Step):
        return item.weight
    action: Callable[[int], int] = item
    return action(10)


relay = make()
print(invoke(relay(run)))
print(invoke(relay(Step(7))))
