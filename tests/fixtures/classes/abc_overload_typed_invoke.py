import abc
import typing


class Formatter(abc.ABC):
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
        return self.prefix + str(n)


def run(c: Compact, a: int | str) -> str:
    return c.describe(a)


f = Compact("tag")
print(run(f, "t"), run(f, 4))
print(f.describe(15), f.describe(7, "a"))

try:
    Formatter()
    print("constructed")
except TypeError as exc:
    print(str(exc))
