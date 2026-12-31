from collections.abc import Sequence


class Item:
    def __init__(self, label: str, early: bool) -> None:
        self.label = label
        self.early = early


class Extra(Item):
    pass


def lookup(values: Sequence[Item], item: Item) -> int:
    try:
        return values.index(item)
    except ValueError as error:
        print(str(error))
        return -1


def put(values: list[Item], item: Item) -> Item:
    print("put", item.label)
    values.append(item)
    return item


a = Item("first", False)
b = Extra("first", False)
c = Extra("first", False)
items: list[Item] = [b, a, b]
print(lookup(items, a), lookup(items, b), lookup(items, c))
print(items.index(put(items, c)), len(items))
print(lookup([], a))


def ordered(values: Sequence[Item]) -> list[Item]:
    return sorted(values, key=lambda entry: entry.label)


middle = Item("middle", True)
records: list[Item] = [middle, a, b, c]
for value in ordered(records):
    print(value.label, value is a, value is b)
print(records[0] is middle)
