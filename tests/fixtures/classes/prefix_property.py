import abc


class Interface(metaclass=abc.ABCMeta):
    __slots__ = ()

    @property
    @abc.abstractmethod
    def read(self) -> str:
        ...


class Parcel(Interface):
    __slots__ = ("label", "size")


    def __init__(self, label: str, size: int):
        self.label = label
        self.size = size

    @property
    def read(self) -> str:
        return self.label + str(self.size)


x = Parcel("λ", 5)
print(x.read)
x.size = 9
print(x.label, x.size)
