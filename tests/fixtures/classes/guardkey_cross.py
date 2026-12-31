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


class Ticket(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        if self.__class__ is not other.__class__:
            return NotImplemented
        return self.n + 1 == other.n


def compare(a: Kind, b: Kind) -> None:
    print(a == b, a != b, b == a, b != a)
    print(hash(a), hash(b))


compare(Flag(-1), Flag(-1))
compare(Flag(4), Ticket(4))
compare(Ticket(4), Flag(5))
compare(Ticket(4), Ticket(5))
