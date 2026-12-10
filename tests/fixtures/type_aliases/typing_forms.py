"""Module-level assignments of typing forms are type aliases."""

import typing
from enum import Enum
from typing import Callable, Optional, Union


class Shade(Enum):
    DARK = "dark"
    LIGHT = "light"


class Point:
    def __init__(self, x: int, y: int) -> None:
        self.x = x
        self.y = y


Text = typing.Union[str, bytes]
Name = Union[str, bytes]
MaybeName = typing.Optional[str]
Count = Optional[int]
Modern = str | None
Pair = typing.Tuple[str, int]
Pairs = typing.List[Pair]
Lookup = typing.Dict[str, MaybeName]
Scale = Callable[[int], int]
MaybePoint = typing.Optional[Point]
Later = Optional["Tree"]
MaybeShade = Union[Shade, None]
Again = MaybeName
Nested = typing.Optional[typing.Union[str, bytes]]
Width: typing.TypeAlias = int
Label: typing.TypeAlias = "str | None"
type Height = int | None


class Tree:
    def __init__(self, label: str, left: Later = None) -> None:
        self.label = label
        self.left = left


def size(value: Text) -> int:
    return len(value)


def named(value: Name) -> str:
    if isinstance(value, bytes):
        return value.decode("ascii")
    return value


def shout(value: MaybeName) -> str:
    return "-" if value is None else value.upper()


def bump(value: Count = None) -> int:
    return 0 if value is None else value + 1


def modern(value: Modern) -> int:
    return -1 if value is None else len(value)


def total(pairs: Pairs) -> int:
    result = 0
    for name, count in pairs:
        result += len(name) * count
    return result


def find(table: Lookup, key: str) -> str:
    return shout(table.get(key))


def apply(scale: Scale, value: int) -> int:
    return scale(value)


def double(value: int) -> int:
    return value * 2


def norm(point: MaybePoint) -> int:
    if point is None:
        return 0
    return point.x * point.x + point.y * point.y


def depth(tree: Later) -> int:
    count = 0
    while tree is not None:
        count += 1
        tree = tree.left
    return count


def shade(value: MaybeShade) -> str:
    return "none" if value is None else value.name


def again(value: Again) -> str:
    return shout(value)


def nested(value: Nested) -> int:
    return -1 if value is None else len(value)


def widen(value: Width) -> Width:
    return value * 3


def label(value: Label) -> str:
    return "?" if value is None else value


def height(value: Height) -> int:
    return 0 if value is None else value


print(size("ab"), size(b"abc"))
print(named("ab"), named(b"cd"))
print(shout("ab"), shout(None))
print(bump(), bump(4))
print(modern("abc"), modern(None))
print(total([("ab", 2), ("c", 5)]))
print(find({"a": "x", "b": None}, "a"), find({"a": "x", "b": None}, "b"), find({}, "c"))
print(apply(double, 21))
print(norm(Point(3, 4)), norm(None))
print(depth(Tree("a", Tree("b", Tree("c")))), depth(None))
print(shade(Shade.DARK), shade(None))
print(again("q"), again(None))
print(nested("abc"), nested(b"ab"), nested(None))
print(widen(7), label(None), label("x"), height(None), height(9))
