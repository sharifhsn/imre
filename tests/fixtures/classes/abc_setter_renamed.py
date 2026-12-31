import abc


class Source(metaclass=abc.ABCMeta):
    @property
    @abc.abstractmethod
    def visible(instance) -> bool | None:
        """Read."""

    @visible.setter
    def visible(instance, value: bool) -> None:
        """Assign."""


class Switch(Source):
    def __init__(instance, flag: bool):
        instance.flag = flag

    @property
    def visible(instance) -> bool:
        return instance.flag

    @visible.setter
    def visible(instance, value: bool) -> None:
        instance.flag = value


x = Switch(True)
print(x.visible)
x.visible = False
print(x.visible)
