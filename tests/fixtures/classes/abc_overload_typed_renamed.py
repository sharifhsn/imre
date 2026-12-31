import abc
import typing


class Bridge(metaclass=abc.ABCMeta):
    @typing.overload
    def render_text(self, n: int, default: None = ...) -> str:
        ...

    @typing.overload
    def render_text(self, n: str, default: str = ...) -> str:
        ...

    @abc.abstractmethod
    def render_text(self, n: int | str, default: str | None = None) -> str:
        """Format a value."""


class Normal(Bridge):
    def __init__(self, prefix: str):
        self.prefix = prefix

    def render_text(self, n: int | str, default: str | None = None) -> str:
        if default is not None:
            return default
        return self.prefix + str(n)


f = Normal("tag")
print(f.render_text(15), f.render_text(7, "a"))

try:
    Bridge()
    print("constructed")
except TypeError as exc:
    print(str(exc))
