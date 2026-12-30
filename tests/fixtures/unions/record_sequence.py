"""The read-only container view retains its original records and owner."""

from collections.abc import Sequence
from typing import Any, Generic, TypeVar


T = TypeVar("T")


class Item(Generic[T]):
    value: int

    def __init__(self, n: int) -> None:
        self.value = n


class Rows:
    def __init__(self, values: Sequence[Item[Any]] | None = None) -> None:
        self.values: Sequence[Item[Any]] | None = values

    def report(self) -> None:
        items = self.values
        if items is None:
            print("no items")
            return
        print(len(items), bool(items))
        if items:
            print(items[-1].value)
        for item in items:
            print(item.value)


class Results:
    def __init__(self, values: list[int]) -> None:
        self.items: Sequence[Item[Any]] = [Item(n) for n in values]

    def report(self) -> None:
        print(len(self.items), self.items[0].value)


def run() -> None:
    view = Rows()
    view.report()
    view.values = ()
    view.report()
    first = Item(2)
    view.values = (first, Item(4))
    first.value = 7
    view.report()
    entries = [first]
    view.values = entries
    entries.append(Item(9))
    view.report()
    first.value = 11
    view.report()
    Results([13, 15]).report()


run()
