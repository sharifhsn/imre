import abc


class Interface(metaclass=abc.ABCMeta):
    __slots__ = ()

    @abc.abstractmethod
    def read(self) -> str:
        ...


class Parcel(Interface):
    __slots__ = ("label", "size")

    def __init__(self, label: str, size: int):
        self.label = label
        self.size = size

    def read(self) -> str:
        return self.label + str(self.size)


try:
    Interface()
except TypeError as exc:
    print(str(exc))
x = Parcel("λ", 5)
print(x.read())
x.size = 9
print(x.label, x.size)
