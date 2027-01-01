"""A type-only base contract does not create a runtime descriptor."""
from __future__ import annotations

from typing import TYPE_CHECKING


class Entry:
    if TYPE_CHECKING:
        @property
        def key(self) -> tuple[int, str]: ...

    def summary(self) -> tuple[int, str]:
        return self.key


class Generated(Entry):
    def __init__(self, value: int) -> None:
        self.value = value
        self.reads = 0

    @property
    def key(self) -> tuple[int, str]:
        self.reads += 1
        return (self.value, "property")


class Stored(Entry):
    def __init__(self) -> None:
        self.key = (3, "field")


def inspect(item: Entry) -> None:
    try:
        print(item.summary())
    except AttributeError as exc:
        print(str(exc))


item = Generated(7)
inspect(item)
print(item.reads)
inspect(Stored())
inspect(Entry())
