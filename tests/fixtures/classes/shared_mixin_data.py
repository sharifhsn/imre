from collections import defaultdict
from typing import ClassVar


def unchanged(cls: type) -> type:
    return cls


class Source:
    offset: int

    def __init__(self, offset: int) -> None:
        self.offset = offset


@unchanged
class Cache:
    entries: ClassVar[dict[tuple[int, str], tuple[int, ...]]] = defaultdict(tuple)

    @staticmethod
    def key(n: int) -> tuple[int, str]:
        return n, "source"

    def save(self, n: int, values: list[int]) -> None:
        self.entries[self.key(n)] = tuple(values)

    def take(self, n: int) -> list[int]:
        where = self.key(n)
        old = self.entries[where]
        del self.entries[where]
        return list(old)


class Reader(Source, Cache):
    def record(self) -> None:
        self.save(self.offset, [1, self.offset])


class Writer(Source, Cache):
    pass


class Detail(Reader, Cache):
    pass


def run() -> None:
    item = Reader(12)
    other = Writer(13)
    child = Detail(14)
    print(item.entries is Cache.entries, child.entries is other.entries)
    item.record()
    print(other.take(12), item.take(12))
    child.record()
    print(other.take(14), len(Cache.entries))


run()
