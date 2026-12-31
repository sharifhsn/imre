import abc


class Interface(metaclass=abc.ABCMeta):
    __slots__ = ()

    @abc.abstractmethod
    def read(self) -> str:
        ...


class Parcel(Interface):
    __slots__ = ("_label", "_size")

    def __init__(self, _label: str, _size: int):
        self._label = _label
        self._size = _size

    def read(self) -> str:
        return self._label + str(self._size)


x = Parcel("λ", 5)
print(x.read())
x._size = 9
print(x._label, x._size)
