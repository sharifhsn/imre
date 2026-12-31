import abc
import typing


class Format:
    __slots__ = ()
    __match_args__ = ("tag",)
    __hash__ = None

    def active(self) -> bool:
        return True


class Card(Format):
    def __init__(self, tag: str) -> None:
        self.tag = tag

    @typing.overload
    def show(self, n: int, tail: None = ...) -> str:
        ...

    @typing.overload
    def show(self, n: str, tail: str = ...) -> str:
        ...

    def show(self, n: int | str, tail: str | None = None) -> str:
        if tail is not None:
            return self.tag + tail
        return self.tag + str(n)


def render(x: Card) -> None:
    print(x.show(2), x.show("cat", "é"))


c = Card("id=")
print(c.show(7), c.show("s", "!"))
render(c)
