"""An ordinary Enum whose members are small integers: identity, value, name,
text, repr, lookup by value, aliases, and a sentinel member as a default."""
from enum import Enum


class Default(Enum):
    token = -1


class Shade(Enum):
    DARK = 1
    LIGHT = 2
    PALE = 2
    ZERO = 0


DEFAULT = Default.token


def show(timeout: Default | None) -> str:
    if timeout is None:
        return "none"
    return "default " + timeout.name


def level(shade: Shade) -> int:
    return shade.value * 10


print(show(DEFAULT), show(None), DEFAULT is Default.token, DEFAULT.value)
print(Shade.DARK.name, Shade.LIGHT.value, Shade.PALE is Shade.LIGHT, Shade.PALE.name)
print(str(Shade.DARK), repr(Shade.LIGHT), repr(Default.token), f"{Shade.ZERO}")
print(Shade(2) is Shade.LIGHT, Shade(0).name, level(Shade.DARK), level(Shade.LIGHT))
print(Shade.DARK == Shade.DARK, Shade.DARK != Shade.LIGHT, Shade.ZERO.value + 5)
print(Shade.DARK)
print(Default.token)
print(repr([Shade.DARK, Shade.ZERO]))
try:
    Shade(7)
except ValueError as error:
    print("ValueError", error)
