from typing import Any


class Marker:
    def __init__(self, value: int) -> None:
        self.value = value


class Child(Marker):
    pass


def inspect(item: type[Any] | Marker | None, expected: Marker) -> None:
    print(item is int, float is not item, item is expected, item is Marker, item is None)


def choose(item: type[Any] | Marker | None, seq: bool) -> type[Any] | tuple[type[Any], ...] | Marker | None:
    if seq:
        return tuple(map(type, [1, 2]))
    return item


def check(item: type[Any] | Marker | None, other: type[Any] | Marker | None) -> None:
    result = choose(item, False)
    print(result is item, result is not other, result is str)
    print(choose(item, True) is not item)


child = Child(7)
inspect(child, child)
check(child, child)
mark = Marker(1)
inspect(mark, mark)
inspect(Marker(1), mark)
inspect(int, mark)
inspect(Marker, mark)
inspect(None, mark)
check(mark, mark)
check(mark, Marker(1))
check(None, None)
check(str, str)
check(int, str)
