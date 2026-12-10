"""Aliases defined in another module annotate values here."""

import typing

import alias_helpers.shapes as shapes
from alias_helpers.shapes import Box, Boxes, MaybeBox, MaybeUnit, Measure, Sizes, Text, Unit, area

Local = typing.Optional[Text]
Table = typing.Dict[str, Boxes]


def length(value: Text) -> int:
    return len(value)


def qualified(value: shapes.Text) -> int:
    return len(value) * 2


def local(value: Local = None) -> int:
    return -1 if value is None else len(value)


def widest(boxes: Boxes) -> MaybeBox:
    best: MaybeBox = None
    for box in boxes:
        if best is None or box.width > best.width:
            best = box
    return best


def unit(value: MaybeUnit) -> str:
    return "" if value is None else value.value


def measured(table: Sizes, measure: Measure) -> int:
    total = 0
    for name in sorted(table):
        box = table[name]
        if box is not None:
            total += measure(box)
    return total


def perimeter(box: Box) -> int:
    return 2 * (box.width + box.height)


def count(table: Table) -> int:
    return sum(len(boxes) for boxes in table.values())


boxes = [Box(2, 3), Box(5, 1), Box(4, 4)]
print(length("abc"), length(b"ab"), qualified("abc"))
print(local(), local("abcd"), local(b"ab"))
print(area(widest(boxes)), area(widest([])), area(None))
print(unit(Unit.POINT), unit(None) == "")
print(measured({"a": boxes[0], "b": None, "c": boxes[2]}, perimeter))
print(count({"x": boxes, "y": []}))
