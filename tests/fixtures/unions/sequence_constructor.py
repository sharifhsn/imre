from collections.abc import Sequence
from typing import cast


class Animal:
    def __init__(self, label: str) -> None:
        self.label = label


class Bird(Animal):
    pass


class Group:
    def __init__(self, members: Sequence[Bird]):
        self.label = members[0].label
        self.narrow = isinstance(members[0], Bird)


class Nest(Group):
    def __init__(self, members: Sequence[Bird]):
        super().__init__(members)


def make(members: Sequence[Animal]) -> Nest:
    return Nest(cast(Sequence[Bird], members))


def print_group(group: Group) -> None:
    print(group.label, group.narrow)


animals: list[Animal] = [Animal("plain")]
print_group(make(animals))
animals[0] = Bird("bird")
print_group(make(animals))
first = Animal("tuple")
print_group(make((first,)))
