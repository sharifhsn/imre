from collections.abc import Iterator, Sequence
from typing import TypeVar

T = TypeVar("T")
Offset = int


def numbered(seq: Sequence[T]) -> Iterator[tuple[Offset, T]]:
    index = len(seq)
    for value in reversed(seq):
        index -= 1
        yield index, value


def run() -> None:
    values = ["zero", "one", "two"]
    cursor = numbered(values)
    values[1] = "middle"
    for position, value in cursor:
        print(position, value)


run()
