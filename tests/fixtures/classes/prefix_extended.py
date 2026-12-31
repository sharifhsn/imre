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


class Large(Parcel):
    __slots__ = ("tag",)

    def __init__(self, tag: str):
        super().__init__("head", 4)
        self.tag = tag


x = Large("tail")
print(x.read(), x.tag)
