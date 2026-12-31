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
        if self.n == 3:
            raise ValueError("hash")
        return self.n

    def __eq__(self, other: object) -> bool:
        return self.n == other.n


try:
    print(hash(Flag(3)))
except ValueError as e:
    print(str(e))
print(hash(Flag(-1)))
