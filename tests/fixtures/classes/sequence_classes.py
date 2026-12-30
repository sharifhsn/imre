from typing import Any
from collections.abc import Sequence


class Marker:
    def __init__(self, value: int) -> None:
        self.value = value


def identify(value: type[Any] | Marker) -> str:
    if isinstance(value, Marker):
        return str(value.value)
    return value.__name__


class Group:
    def __init__(self, items: Sequence[type[Any] | Marker]) -> None:
        self.names = [identify(item) for item in items]
        self.size = len(items)
        self.first = identify(items[0]) if items else ""
        self.last = identify(items[-1]) if items else ""


def run(values: Any) -> None:
    keys = tuple(map(type, values))
    group = Group(keys)
    print(group.names)
    print(group.size, group.first, group.last)
    print(keys)


run(("abc", 1, None, 1.0))
run([])
print(Group((int, str, bool)).names)
items: list[type[Any] | Marker] = [str, Marker(45), int]
print(Group(items).names)
