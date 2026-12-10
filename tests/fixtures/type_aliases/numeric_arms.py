"""Aliases keep the scalar arms they write, though ty reads `int | float` as `float`."""

import typing
from typing import Union

Number = Union[int, float]
Spelled = int | float
Declared: typing.TypeAlias = int | float
Nested = Spelled | None


def kind(value: Number = 1) -> str:
    if isinstance(value, int):
        return "int " + str(value)
    return "float " + str(value)


def spelled(value: Spelled) -> str:
    return kind(value)


def declared(value: Declared = 2) -> str:
    return kind(value)


def nested(value: Nested = None) -> str:
    return "none" if value is None else kind(value)


print(kind(), kind(3), kind(2.5))
print(spelled(4), spelled(0.5))
print(declared(), declared(1.25))
print(nested(), nested(7), nested(7.5))
