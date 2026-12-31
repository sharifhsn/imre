from abc import ABCMeta, abstractmethod


class Kind(metaclass=ABCMeta):
    __slots__ = ()

    @abstractmethod
    def __hash__(self) -> int:
        ...

    @abstractmethod
    def __eq__(self, other: object) -> bool:
        ...


class Flag(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        return self.n == other.n


class Icon(Flag):
    def __eq__(self, other: object) -> bool:
        return True


def read(x: Flag) -> int:
    return hash(x)


try:
    print(read(Icon(12)))
except TypeError as e:
    print(str(e))
