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


class Guide(Kind):
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return -self.n

    def __eq__(self, other: object) -> bool:
        return self.n == other.n


def get(k: Kind) -> int:
    return hash(k)


print(get(Flag(13)),get(Guide(13)))
