"""A bound TypeVar describes the actual class supplied to a factory."""

from typing import TypeVar

Item = TypeVar("Item", bound="Entry")


class Entry:
    def __init__(self, number: int) -> None:
        self.number = number

    @classmethod
    def make(cls: type[Item], number: int) -> Item:
        return cls(number)


class Derived(Entry):
    def read(self) -> int:
        return self.number + 1


def main() -> None:
    base = Entry.make(11)
    child = Derived.make(13)
    print(base.number, child.read(), isinstance(child, Derived))


main()
