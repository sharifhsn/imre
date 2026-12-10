"""An alias of a union with no exact layout declares the word with the same members."""

import typing
from typing import Optional, Union

Scalar = typing.Union[int, str, None]
Number = Union[int, float]
Payload = Optional[Union[bytes, bytearray, str]]
Wide = Scalar | float


class Cell:
    def __init__(self, value: Scalar, weight: Number = 1) -> None:
        self.value = value
        self.weight = weight

    def text(self) -> str:
        return describe(self.value)

    def scaled(self, factor: Number) -> float:
        return weigh(self.weight) * weigh(factor)

def describe(value: Scalar) -> str:
    if value is None:
        return "none"
    if isinstance(value, str):
        return "str:" + value
    return "int:" + str(value * 2)


def weigh(value: Number) -> float:
    if isinstance(value, int):
        return float(value * 2)
    return value


def size(value: Payload = None) -> int:
    if value is None:
        return -1
    return len(value)


def widest(value: Wide) -> str:
    if value is None:
        return "none"
    if isinstance(value, float):
        return "float"
    if isinstance(value, int):
        return "int"
    return "str"


print(describe(3), describe("ab"), describe(None))
print(Cell(4).text(), Cell("ab", 2.5).text(), Cell(None).text())
print(Cell(1, 3).scaled(2), Cell(1, 1.5).scaled(2.0))
print(size(), size(b"abc"), size(bytearray(b"ab")), size("abcd"))
print(widest(1.5), widest(2), widest("x"), widest(None))
