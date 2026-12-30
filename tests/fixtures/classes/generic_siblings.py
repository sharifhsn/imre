"""Shared generic roots, one storage parent and one fieldless parent."""

import abc
import typing as t


T = t.TypeVar("T")
U = t.TypeVar("U", default=t.Any)


class Base(t.Generic[T, U], abc.ABC):
    label: str

    @property
    @abc.abstractmethod
    def code(self) -> int:
        ...

    def common(self) -> int:
        return 40


class Intermediate(Base[T], t.Generic[T]):
    kind: str


class Stored(Intermediate[T], t.Generic[T]):
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def selected(self) -> str:
        return "first"

    def add(self) -> int:
        return super().common() + self.value


class Described(Intermediate[int]):
    kind = "integer"
    label = "right"
    scale = 2

    def selected(self) -> str:
        return "second"

    def describe(self) -> str:
        return self.kind


class Concrete(Stored[int], Described):
    label = "concrete"

    @property
    def code(self) -> int:
        return self.value


item = Concrete(2)
print(item.label, item.kind, item.scale, Concrete.kind, Described.label)
print(item.code, item.selected(), item.describe(), item.add())
print(isinstance(item, Stored), isinstance(item, Described), isinstance(item, Base))
