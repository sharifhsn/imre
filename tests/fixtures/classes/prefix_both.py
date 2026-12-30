import abc


class Interface(metaclass=abc.ABCMeta):
    __slots__ = ()

    @abc.abstractmethod
    def read(self) -> str:
        ...


class Mid(Interface):
    __slots__ = ()


class Parcel(Mid):
    __slots__ = ("label", "size")

    def __init__(self, label: str, size: int):
        self.label = label
        self.size = size

    def read(self) -> str:
        return self.label + str(self.size)


x = Parcel("λ", 5)
print(x.read())
x.size = 9
print(x.label, x.size)
