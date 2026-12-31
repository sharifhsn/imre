"""Set defaults capture a definition-time value and share it across calls."""

from typing import Final

RED: Final = {"rose", "ruby"}
BLUE: Final = {"ocean"}
GREEN: Final = {"fern"}


def remember(name: str, colors: set[str] = RED | BLUE | GREEN) -> bool:
    if name in colors:
        return True
    colors.add(name)
    return False


def visit(name: int, *, seen: set[int] = {1, 2}) -> int:
    seen.add(name)
    return len(seen)


def count(values: set[str] = BLUE) -> int:
    return len(values)


RED.add("after")
print(remember("after"), remember("fern"), remember("ruby"), remember("after"))
print(count())
print(remember("violet", BLUE), remember("violet"), remember("violet"))
print(count())
print(visit(3), visit(4), visit(8, seen={0}), visit(0))


def mark(key: int, seen: set[int] = {1}) -> bool:
    known = key in seen
    seen.add(key)
    return known


print(mark(1), mark(2), mark(2), mark(2, {3}), mark(3))
