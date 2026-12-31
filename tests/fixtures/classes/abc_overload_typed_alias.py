import abc
from typing import overload as variant
from abc import abstractmethod as required, ABCMeta as AM


class Formatter(metaclass=AM):
    @variant
    def describe(self, n: int, default: None = ...) -> str:
        ...

    @variant
    def describe(self, n: str, default: str = ...) -> str:
        ...

    @required
    def describe(self, n: int | str, default: str | None = None) -> str:
        """Format a value."""


class Compact(Formatter):
    def __init__(self, prefix: str):
        self.prefix = prefix

    def describe(self, n: int | str, default: str | None = None) -> str:
        if default is not None:
            return default
        return self.prefix + str(n)


f = Compact("tag")
print(f.describe(15), f.describe(7, "a"))

try:
    Formatter()
    print("constructed")
except TypeError as exc:
    print(str(exc))
