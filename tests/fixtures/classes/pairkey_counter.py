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
        print("hash", self.n)
        self.n += 1
        return self.n

    def __eq__(self, other: object) -> bool:
        return self.n == other.n


a = Flag(2)
b = Flag(2)
print(hash(a), hash(a), a.n, hash(b))
