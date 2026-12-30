from abc import ABCMeta as Meta, abstractmethod as declaration


class Dial(metaclass=Meta):
    @property
    @declaration
    def active(self) -> bool | None:
        """Read."""

    @active.setter
    def active(self, value: bool) -> None:
        """Assign."""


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
