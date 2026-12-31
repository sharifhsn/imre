import abc


class Dial(metaclass=abc.ABCMeta):
    @property
    @abc.abstractmethod
    def active(self) -> bool | None:
        """Read."""

    @active.setter
    @abc.abstractmethod
    def active(self, value: bool) -> None:
        """Assign."""


try:
    x = Dial()
    print("constructed")
except TypeError as exc:
    print(str(exc))
