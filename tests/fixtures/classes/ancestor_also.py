import abc
import typing


class Format(metaclass=abc.ABCMeta):
    __slots__ = ()
    __match_args__ = ("tag",)

    @typing.overload
    def show(self, n: int, tail: str | None = ...) -> str:
        ...

    @typing.overload
    def show(self, n: str, tail: str | None = ...) -> str:
        ...

    @abc.abstractmethod
    def show(self, n: int | str, tail: str | None = None) -> str:
        ...


class Card(Format):
    def __init__(self, tag: str) -> None:
        self.tag = tag

    @typing.overload
    def show(self, n: int, tail: str | None = ...) -> str:
        ...

    @typing.overload
    def show(self, n: str, tail: str | None = ...) -> str:
        ...

    def show(self, n: int | str, tail: str | None = None) -> str:
        if tail is not None:
            return self.tag + tail
        return self.tag + str(n)


def render(x: Format) -> None:
    print(x.show(2), x.show("cat", "é"))


c = Card("id=")
print(c.show(7), c.show("s", "!"))
render(c)
