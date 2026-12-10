"""Equality between values typed as a union of classes, including through a helper."""

from dataclasses import dataclass


@dataclass
class Circle:
    radius: int


@dataclass
class Square:
    side: int


@dataclass(eq=False)
class Mark:
    text: str


def same(left: Circle | Square | Mark, right: Circle | Square | Mark) -> bool:
    return left == right


def differ(left: Circle | Square | Mark, right: Circle | Square | Mark) -> bool:
    return left != right


mark = Mark("m")
print(same(Circle(1), Circle(1)), same(Circle(1), Circle(2)))
print(same(Circle(1), Square(1)), same(Square(3), Square(3)))
print(same(mark, mark), same(mark, Mark("m")))
print(differ(Circle(1), Circle(1)), differ(Circle(1), Square(1)), differ(mark, Mark("m")))
