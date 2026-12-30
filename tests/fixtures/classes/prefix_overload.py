import typing
import abc


class Interface(metaclass=abc.ABCMeta):
    __slots__ = ()

    @typing.overload
    def read(self, *, prefix: bool = ...) -> str: ...

    @typing.overload
    def read(self, *, prefix: str) -> str: ...

    @abc.abstractmethod
    def read(self, *, prefix: bool | str = False) -> str:
        ...


class Parcel(Interface):
    __slots__ = ("label", "size")

    def __init__(self, label: str, size: int):
        self.label = label
        self.size = size

    def read(self, *, prefix: bool | str = False) -> str:
        return self.label + str(self.size)


x = Parcel("λ", 5)
print(x.read())
x.size = 9
print(x.label, x.size)
