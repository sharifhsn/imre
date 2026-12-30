from collections.abc import Sequence
from typing import TypeVar, Generic


class Entry:
    def __init__(self, value: int) -> None:
        self.value = value

    def read(self) -> int:
        return self.value


class Incremented(Entry):
    def read(self) -> int:
        return self.value + 1


T = TypeVar("T", bound=Entry, covariant=True)


class Bucket(Generic[T]):
    def __init__(self, items: Sequence[T]) -> None:
        self.items: Sequence[T] = [x for x in items]

    def get(self, i: int) -> T:
        return self.items[i]


def run() -> None:
    values: list[Entry] = [Entry(1), Incremented(2)]
    bucket = Bucket(values)
    print(bucket.get(0).read(), bucket.get(1).read())
    values.append(Entry(5))
    print(bucket.get(1).read())


run()
