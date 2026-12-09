"""Entry of the `imre check --all-blockers` fixture.

Four constructs here and in `geometry` are refused independently of each other,
one more diagnostic only follows from the first, and `report` compiles.
"""

from geometry import Square, area_of, describe, scale
from report import render


def total(sides: list[int]) -> int:
    result = 0
    for side in sides:
        result += area_of(Square(side))
    return result


def label(side: int) -> str:
    try:
        pass
    except* ValueError:
        pass
    return describe(Square(side))


def main() -> None:
    print(total([1, 2, 3]))
    print(label(2))
    print(scale(Square(2), 3).side)
    print(render([1, 2, 3]))


main()
