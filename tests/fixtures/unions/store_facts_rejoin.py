from enum import Enum
from pathlib import Path


class Color(Enum):
    RED = "red"
    BLUE = "blue"


class Point:
    def __init__(self, x: int) -> None:
        self.x = x


class Circle:
    def __init__(self, radius: int) -> None:
        self.radius = radius


def total(marks: bytes | list[bytes]) -> int:
    if isinstance(marks, bytes):
        marks = [marks]
    return sum([len(mark) for mark in marks])


def widest(marks: bytes | list[bytes]) -> bytes:
    if not isinstance(marks, list):
        marks = [marks, b"-"]
    best = b""
    for mark in marks:
        if len(mark) > len(best):
            best = mark
    return best


def stem(target: str | Path) -> str:
    if isinstance(target, str):
        target = Path(target)
    return target.stem


def spelled(target: str | Path) -> int:
    if isinstance(target, Path):
        target = target.name
    return len(target)


def shade(color: str | Color) -> str:
    if isinstance(color, str):
        color = Color.BLUE if color == "blue" else Color.RED
    return color.name


def members(names: str | frozenset[str]) -> int:
    if isinstance(names, str):
        names = frozenset(names.split(","))
    return len(names)


def radius(shape: Point | Circle) -> int:
    if isinstance(shape, Point):
        shape = Circle(shape.x * 2)
    return shape.radius


def count(flag: bool | int) -> int:
    if isinstance(flag, bool):
        flag = 10 if flag else 20
    return flag + 1


def size(value: str | bytes | Path) -> int:
    if isinstance(value, Path):
        value = value.name
    elif isinstance(value, bytes):
        value = "b" * len(value)
    return len(value.upper())


print(total(b"abc"), total([b"a", b"bc", b"def"]), widest(b"abc"), widest([b"a", b"bcd"]), widest(b""))
print(stem("a/b.txt"), stem(Path("c/d.py")), spelled("abc"), spelled(Path("x/yz.txt")))
print(shade("blue"), shade("other"), shade(Color.RED))
print(members("a,b,a"), members(frozenset({"x"})))
print(radius(Point(3)), radius(Circle(5)))
print(count(True), count(False), count(7))
print(size("ab"), size(b"abc"), size(Path("d/efgh")))
