"""A list of objects holds instances of any class; tests and calls read them back."""

from typing import Any


class Engine:
    power: int

    def __init__(self, power: int) -> None:
        self.power = power

    def describe(self) -> str:
        return "engine " + str(self.power)


class Turbo(Engine):
    boost: int

    def __init__(self, power: int, boost: int) -> None:
        super().__init__(power)
        self.boost = boost

    def describe(self) -> str:
        return "turbo " + str(self.boost)


def kind(value: Any) -> str:
    if isinstance(value, Turbo):
        return "turbo " + str(value.boost)
    if isinstance(value, Engine):
        return "engine " + str(value.power)
    return "other"


values: list[Any] = [Engine(3), Turbo(4, 9), 5, "text", None, 2.5, [1], {"k": 1}]
print([kind(value) for value in values])
for value in values:
    if isinstance(value, Engine):
        print(value.describe())
first = values[0]
print(first.describe(), values[1].describe())
objects: list[object] = [Turbo(1, 2), Engine(7)]
print([item.describe() for item in objects])
