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


class Mid(Formatter):
    pass


class Compact(Mid):
    def __init__(self, prefix: str):
        self.prefix = prefix

    @typing.overload
    def describe(self, n: int, default: None = ...) -> str:
        ...

    @typing.overload
    def describe(self, n: str, default: str = ...) -> str:
        ...

    def describe(self, n: int | str, default: str | None = None) -> str:
        if default is not None:
            return default
        return self.prefix + str(n)


f = Compact("tag")
print(f.describe(15), f.describe("7", "a"))

try:
    Formatter()
    print("constructed")
except TypeError as exc:
    print(str(exc))
