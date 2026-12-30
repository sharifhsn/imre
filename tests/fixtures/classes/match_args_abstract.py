import abc


class Proto(metaclass=abc.ABCMeta):
    __slots__ = ()
    __match_args__ = ("_value",)

    @property
    def _value(self) -> str:
        return "fixed"

    @abc.abstractmethod
    def read(self) -> str:
        ...


print(Proto.__match_args__)
