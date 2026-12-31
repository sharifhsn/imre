"""Slot order is independent of the generated initializer's argument order."""
from dataclasses import dataclass


@dataclass()
class Match(object):
    __slots__ = ("text", "n")
    n: int
    text: str


@dataclass(frozen=True)
class Point:
    __slots__ = ("x",)
    x: int


def change(m: Match) -> str:
    m.text = "updated"
    return "done"


def run() -> None:
    m = Match(5, "word")
    print(Match.__slots__, m.text, m.n)
    print(m, m == Match(n=5, text="word"))
    print(m, change(m), m)
    m.text = "changed"
    print(m, m == Match(5, "word"))
    p = Point(2 ** 74)
    print(Point.__slots__, p, p.x == 2 ** 74)


run()
