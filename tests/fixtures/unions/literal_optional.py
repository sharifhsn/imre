"""None in a literal domain may appear anywhere, including on its own."""
from typing import Literal


def position(n: int) -> Literal["head", "tail", None]:
    if n > 0:
        return "head"
    elif n < 0:
        return "tail"
    return None


def width(n: Literal[None, -1, 1]) -> int:
    if n is None:
        return 0
    return n


def flag(value: Literal[True, None]) -> bool:
    return value is not None


def missing() -> Literal[None, None]:
    return None


for n in [-1, 0, 1]:
    print(position(n))
print(width(-1), width(None), width(1))
print(flag(None), flag(True), missing())
