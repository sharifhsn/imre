"""ABC membership examines type methods without entering them."""

import typing
from collections.abc import Collection, Iterable, Iterator


class Legacy:
    def __getitem__(self, index: int) -> int:
        print("unexpected index")
        return index


class Stream:
    def __iter__(self) -> Iterator[int]:
        print("unexpected iteration")
        yield 1


class Bag(Stream):
    def __contains__(self, item: int) -> bool:
        print("unexpected search")
        return True

    def __len__(self) -> int:
        print("unexpected length")
        return 1


def describe(value: Stream) -> None:
    print(isinstance(value, Iterable), isinstance(value, Collection), isinstance(value, Iterator))


def classify(value: str | bytes | None) -> None:
    print(isinstance(value, Iterable), isinstance(value, (Collection, int)))


def make() -> list[int]:
    print("once")
    return [2, 4]


describe(Stream())
describe(Bag())
print(isinstance(Legacy(), Iterable))
print(isinstance(make(), typing.Iterable), isinstance((1, 2), Collection))
print(isinstance({"key": 3}, Iterable), isinstance({3}, Collection))
print(isinstance(range(4), Collection), isinstance(1, Iterator))
classify("test")
classify(None)
classify(b"bytes")
