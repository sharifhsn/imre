"""A cast cannot change list identity or promise a subclass layout."""

from collections.abc import Sequence
from typing import cast


class Base:
    def __init__(self, label: str) -> None:
        self.label = label


class Derived(Base):
    pass


def inspect(items: Sequence[Derived], source: list[Base]) -> None:
    print(items is source, items[0].label, isinstance(items[0], Derived))
    source[0] = Derived("new")
    print(items[0].label, isinstance(items[0], Derived))


def show(items: Sequence[Base]) -> None:
    print(items[0].label)


values: list[Base] = [Base("plain")]
inspect(cast(Sequence[Derived], values), values)
show([Derived("item")])


class Wrapper:
    def __init__(self, items: Sequence[Derived], source: list[Base]) -> None:
        self.shared = items is source
        self.label = items[0].label
        self.kind = isinstance(items[0], Derived)


values[0] = Base("again")
wrapped = Wrapper(cast(Sequence[Derived], values), values)
print(wrapped.shared, wrapped.label, wrapped.kind)
