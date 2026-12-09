"""An Any parameter receives every kind of value and is narrowed by tests."""

from typing import Any


class Shape:
    name: str

    def __init__(self, name: str) -> None:
        self.name = name

    def describe(self) -> str:
        return "shape " + self.name


class Circle(Shape):
    radius: int

    def __init__(self, radius: int) -> None:
        super().__init__("circle")
        self.radius = radius

    def describe(self) -> str:
        return "circle of radius " + str(self.radius)


class Ring(Circle):
    def describe(self) -> str:
        return "ring of radius " + str(self.radius)


class Other:
    tag: int

    def __init__(self) -> None:
        self.tag = 7


def classify(value: Any) -> str:
    if value is None:
        return "none"
    if isinstance(value, bool):
        return "bool"
    if isinstance(value, int):
        return "int " + str(value + 1)
    if isinstance(value, float):
        return "float " + str(value * 2.0)
    if type(value) is str:
        return "str " + value.upper()
    if isinstance(value, bytes):
        return "bytes " + str(len(value))
    if isinstance(value, Circle):
        return "circle " + str(value.radius) + ": " + value.describe()
    if isinstance(value, Shape):
        return value.describe()
    if isinstance(value, (list, tuple)):
        return "sequence"
    if isinstance(value, dict):
        return "dict"
    return "other"


def text_length(value: object) -> int:
    if isinstance(value, str):
        return len(value)
    return -1


def is_shape(value: object) -> bool:
    return isinstance(value, Shape)


def is_number(value: Any) -> bool:
    return isinstance(value, (int, float))


print(classify(None))
print(classify(True))
print(classify(41))
print(classify(2**80))
print(classify(1.25))
print(classify("text"))
print(classify(b"abc"))
print(classify(Shape("plain")))
print(classify(Circle(3)))
print(classify(Ring(4)))
print(classify(Other()))
print(classify([1, 2, 3]))
print(classify((1, "a")))
print(classify({"k": 1}))
print(text_length("four"), text_length(4), text_length(None))
print(is_shape(Ring(1)), is_shape(Other()), is_shape("Shape"), is_shape(None))
print(is_number(1), is_number(2.5), is_number(False), is_number("1"), is_number(None))
