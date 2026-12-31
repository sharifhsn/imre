"""A read-only input keeps its actual representation across typing.cast."""
from collections.abc import Sequence
from typing import cast


class Count:
    def __init__(self, items: Sequence[str]) -> None:
        self.total = len(items)


class Derived(Count):
    pass


def direct(items: Sequence[str]) -> Count:
    return Count(items)


def wrapped(items: Sequence[str]) -> Derived:
    return Derived(cast(Sequence[int], items))


print(direct(["a", "b"]).total, wrapped(("one",)).total)
print(direct(()).total, wrapped(["a", "b", "c"]).total)
