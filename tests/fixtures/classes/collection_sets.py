"""Closed Collection alternatives retain aliases and distinguish empty sets."""
from collections.abc import Collection
from enum import Enum


class Flavor(Enum):
    MILD = 1
    HOT = 7


def total(values: Collection[int] = ()) -> int:
    result = 0
    for item in values:
        result += item
    print(bool(values), len(values), result)
    return result


def show(items: Collection[Flavor] = ()) -> None:
    values = set(items)
    score = 0
    for value in values:
        score += value.value
    print(bool(items), len(items), len(values), score)


def source(values: Collection[int]) -> Collection[int]:
    print("once")
    return values


def grow(items: Collection[int], original: list[int]) -> int:
    result = 0
    for x in source(items):
        result += x
        if x == 2:
            original.append(5)
    return result


total()
total([8, 12])
total((3, 6))
total({7, 4})
numbers: set[int] = set()
view = source(numbers)
total(view)
numbers.add(19)
total(view)
values = [2, 1]
print(grow(values, values))
show()
show((Flavor.HOT, Flavor.HOT))
show([Flavor.MILD])
show({Flavor.MILD, Flavor.HOT})
