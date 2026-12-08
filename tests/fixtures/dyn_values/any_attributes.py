"""Fields and properties read and written through an Any value are found by class."""

from typing import Any


class Point:
    x: int
    y: int

    def __init__(self, x: int, y: int) -> None:
        self.x = x
        self.y = y

    @property
    def total(self) -> int:
        return self.x + self.y


class Point3(Point):
    z: int

    def __init__(self, x: int, y: int, z: int) -> None:
        super().__init__(x, y)
        self.z = z

    @property
    def total(self) -> int:
        return self.x + self.y + self.z


class Label:
    x: str
    text: str

    def __init__(self, text: str) -> None:
        self.x = "left"
        self.text = text


class Empty:
    pass


def first(value: Any) -> int:
    return value.y


def describe(value: Any) -> str:
    return str(value.x)


def total(value: Any) -> int:
    return value.total


def move(value: Any, amount: int) -> None:
    value.y = amount


def rename(value: Any, text: Any) -> None:
    value.text = text


def depth(value: object) -> int:
    if isinstance(value, Point3):
        return value.z
    return 0


point = Point(1, 2)
solid = Point3(1, 2, 3)
label = Label("origin")
print(first(point), first(solid))
print(describe(point), describe(solid), describe(label))
print(total(point), total(solid))
move(point, 10)
move(solid, 20)
print(point.y, solid.y, total(point), total(solid))
rename(label, "renamed")
print(label.text)
print(depth(point), depth(solid), depth(label))
others: list[Any] = [label, Empty(), 5, "text", None]
for value in others:
    try:
        print(first(value))
    except AttributeError as error:
        print("AttributeError:", error)
try:
    print(total(label))
except AttributeError as error:
    print("AttributeError:", error)
copies: list[Any] = [point, solid]
print(sum([first(item) for item in copies]))
