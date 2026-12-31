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
        if self.__class__ is not other.__class__:
            return NotImplemented
        return self.n == other.n


class Icon(Flag):
    pass


def compare(x: Kind, y: Kind) -> None:
    print(x == y, x != y, hash(x), hash(y))


compare(Flag(1), Flag(1))
compare(Flag(3), Icon(3))
compare(Icon(4), Icon(4))
