from enum import Enum, StrEnum
from typing import Any


def show(value: Any) -> None:
    cls = type(value)
    print(cls, cls.__name__, cls.__qualname__, cls.__module__)


class Kind(Enum):
    ALPHA = "alpha"
    BETA = "beta"


class Color(StrEnum):
    RED = "red"
    PINK = "pink"


show(Kind.ALPHA)
show(Kind.BETA)
show(Color.RED)
show(Color.PINK)
print(Kind.ALPHA, Color.RED)
