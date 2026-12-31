"""Returning a fixed record through an Iterator annotation remains lazy."""

from collections.abc import Iterator


class Count:
    def __init__(self, index: int) -> None:
        self.index = index

    def __iter__(self) -> "Count":
        return self

    def __next__(self) -> int:
        self.index += 1
        if self.index == 3:
            raise ValueError("three")
        if self.index >= 5:
            raise StopIteration("done")
        return self.index


def as_cursor(source: Count) -> Iterator[int]:
    return iter(source)


def choose(first: bool) -> Iterator[int]:
    if first:
        return iter(Count(3))
    return iter([5, 6])


class Line:
    def __init__(self, value: str) -> None:
        self.value = value


class Lines:
    def __init__(self) -> None:
        self.counter = 0

    def __iter__(self) -> "Lines":
        return self

    def __next__(self) -> Line:
        self.counter += 1
        if self.counter > 2:
            raise StopIteration
        return Line("row " + str(self.counter))


def lines() -> Iterator[Line]:
    return iter(Lines())


def run() -> None:
    owner = Count(0)
    cursor = as_cursor(owner)
    again = as_cursor(owner)
    print(owner.index, owner is cursor, cursor is again, id(cursor) == id(owner))
    print(next(cursor), next(again), owner.index)
    try:
        print(next(cursor, 99))
    except ValueError as e:
        print(str(e))
    print(next(cursor, 99))
    try:
        print(next(cursor))
    except StopIteration as exc:
        print(str(exc))
    print(next(again, -1), owner.index)
    print(list(choose(True)), list(choose(False)))
    values = lines()
    print(next(values).value)
    for line in values:
        print(line.value)


run()
