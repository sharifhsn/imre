import abc
import typing


class Formatter(metaclass=abc.ABCMeta):
    @typing.overload
    def describe(self, n: int, default: None = ...) -> str:
        ...

    @typing.overload
    def describe(self, n: str, default: str = ...) -> str:
        ...

    @abc.abstractmethod
    def describe(self, n: int | str, default: str | None = None) -> str:
        """Format a value."""


class Compact(Formatter):
    def __init__(self, prefix: str):
        self.prefix = prefix

    def describe(self, n: int | str, default: str | None = None) -> str:
        if default is not None:
            return default
        if isinstance(n, int):
            return self.prefix + str(n + 1)
        return n + self.prefix


f = Compact("tag")
print(f.describe(15), f.describe("π"))

try:
    Formatter()
    print("constructed")
except TypeError as exc:
    print(str(exc))
