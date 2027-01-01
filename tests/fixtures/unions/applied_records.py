"""Partial specialization of a generic record union."""

from typing import Generic, TypeVar, Union

T = TypeVar("T")
E = TypeVar("E", bound=Exception)


class Data(Generic[T]):
    def __init__(self, item: T):
        self.item = item

    def get(self) -> T:
        return self.item


class Failed(Generic[E]):
    def __init__(self, error: E):
        self.error = error

    def why(self) -> E:
        return self.error


class Fault(Exception):
    pass


U = TypeVar("U")
Outcome = Union[Data[T], Failed[E]]  # noqa: UP007 - exercise a legacy subscriptable union alias
Partial = Outcome[U, Fault]
Items = Partial[list[int]]


def choose(flag: bool, values: list[int]) -> Partial[list[int]]:
    if flag:
        return Data(values)
    return Failed(Fault("invalid"))


def show(value: Items) -> None:
    if isinstance(value, Data):
        entries = value.get()
        entries.append(91)
        print(entries)
    else:
        print(str(value.why()))


values = [1, 2]
show(choose(True, values))
show(choose(False, values))
print(values)
