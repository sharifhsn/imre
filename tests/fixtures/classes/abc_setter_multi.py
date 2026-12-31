import abc


class Dial(metaclass=abc.ABCMeta):
    @property
    @abc.abstractmethod
    def active(self) -> bool | None:
        """Read."""

    @property
    @abc.abstractmethod
    def other(self) -> int:
        pass

    @active.setter
    def active(self, value: bool) -> None:
        """Assign."""


try:
    Dial()
except TypeError as exc:
    print(str(exc))
