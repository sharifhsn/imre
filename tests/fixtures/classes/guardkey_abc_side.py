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
        print('equal', self.n)
        return self.n == other.n


class Icon(Flag):
    pass


def load(n: int) -> Flag:
    print("new", n)
    if n == 1:
        return Icon(n)
    return Flag(n)


print(load(1) != load(0), load(2) == load(2))
