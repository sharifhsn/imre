import typing as t
from collections.abc import Callable


V = t.TypeVar("V")


def inc(n: int) -> int:
    return n + 1


class Step:
    def __init__(self, weight: int):
        self.weight = weight


class Invoker:
    def invoke(self, choice: Step | t.Callable[..., V], /, n: int) -> t.Any | V:
        if isinstance(choice, Step):
            return choice.weight
        func: Callable[[int], int] = choice
        return func(n)

    def reverse(self, action: Callable[..., V] | Step) -> V | t.Any:
        if isinstance(action, Step):
            return "step"
        apply: Callable[[int], int] = action
        return apply(10)

    def pure(self, action: Callable[..., V]) -> t.Any:
        apply: Callable[[int], int] = action
        return apply(2)


invoker = Invoker()
print(invoker.invoke(inc, 4))
print(invoker.invoke(Step(17), 4))
print(invoker.reverse(inc))
print(invoker.reverse(Step(41)))
print(invoker.pure(inc))
