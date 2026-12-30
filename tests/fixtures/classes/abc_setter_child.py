import abc


class Dial(metaclass=abc.ABCMeta):
    @property
    @abc.abstractmethod
    def active(self) -> bool | None:
        """Read."""

    @active.setter
    def active(self, value: bool) -> None:
        """Assign."""


class Idle(Dial):
    pass


try:
    x = Idle()
    print("constructed")
except TypeError as exc:
    print(str(exc))
