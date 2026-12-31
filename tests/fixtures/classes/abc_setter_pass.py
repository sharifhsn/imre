import abc


class Dial(metaclass=abc.ABCMeta):
    @property
    @abc.abstractmethod
    def active(self) -> bool | None:
        ...

    @active.setter
    def active(self, value: bool) -> None:
        pass


class Actual(Dial):
    def __init__(self, flag: bool):
        self.flag = flag

    @property
    def active(self) -> bool:
        return self.flag

    @active.setter
    def active(self, value: bool) -> None:
        self.flag = value


x = Actual(True)
print(x.active)
x.active = False
print(x.active)
