"""C3 lookup on siblings with one inherited, fixed instance layout."""

from abc import ABC, abstractmethod


class Root(ABC):
    def __init__(self, n: int) -> None:
        self.n = n

    @property
    def total(self) -> int:
        return 1

    @property
    @abstractmethod
    def offset(self) -> int: ...

    def rate(self) -> int:
        return 2


class Mixin(Root):
    @property
    def total(self) -> int:
        return self.n + super().total

    def rate(self) -> int:
        return 10 + super().rate()


class Policy(Root):
    @property
    def total(self) -> int:
        self.n += 1
        return self.offset + self.rate()

    @property
    def offset(self) -> int:
        return 5

    def rate(self) -> int:
        return 100 + super().rate()


class Both(Mixin, Policy):
    @property
    def total(self) -> int:
        return 1000 + super().total


class Specialized(Both):
    @property
    def offset(self) -> int:
        return 7


def show(obj: Root) -> None:
    print(obj.total, obj.n, obj.rate(), obj.offset)


# Reversing the direct base list changes the next target of super().
class Reversed(Policy, Mixin):
    pass


def from_right(obj: Policy) -> None:
    print(obj.total, obj.rate(), obj.offset, obj.n)


show(Policy(1))
show(Both(2))
show(Specialized(3))
show(Reversed(4))
from_right(Both(5))
