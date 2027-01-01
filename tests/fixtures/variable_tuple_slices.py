"""Variable-width tuple slices preserve identity, order and rooted elements."""

from pathlib import Path


def mark(value: int) -> int:
    print("bound", value)
    return value


def integers(values: tuple[int, ...]) -> None:
    print(values[:], values[:] is values, values[-100:100:1] is values)
    print(values[1:-1], values[::-1], values[:-1:-1], values[::-2])
    print(values[mark(1) : mark(4) : mark(2)])
    width = 2**100
    print(values[-width:width], values[::width], values[::-width])
    try:
        print(values[::mark(0)])
    except ValueError as e:
        print(str(e))


def objects(fields: tuple[tuple[str, ...], ...]) -> tuple[tuple[str, ...], ...]:
    return fields[::-2]


def names(path: Path) -> None:
    print(path.parts[:1] == ("..",), path.parts[1:])


integers(())
integers((2**90,))
integers((1, 2**100, 3, 4, 5))
print(objects((("x", "y"), (), ("β",))))


def check_alias(data: tuple[tuple[str, ...], ...]) -> None:
    reverse = data[::-1]
    print(reverse, data[:] is data, reverse[0] is data[-1])


def select(data: tuple[str, ...], step: int) -> tuple[str, ...]:
    return data[::step]


check_alias((("nested",), ("kept", "alive")))
try:
    print(select(("text",), 0))
except ValueError as error:
    print("caught", str(error))
names(Path("../d/f.py"))
names(Path("leaf"))
