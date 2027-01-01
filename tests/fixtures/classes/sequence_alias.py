from collections.abc import Sequence


class Item:
    def __init__(self, name: str) -> None:
        self.name = name


class Group:
    __slots__ = ("items",)

    def __init__(self, items: Sequence[Item]) -> None:
        self.items = items

    def last(self) -> str:
        return self.items[-1].name


class Cache:
    def __init__(self, values: Sequence[int]) -> None:
        self.values: Sequence[int] = values


def run() -> None:
    source = [Item("before")]
    first = Group(source)
    second = Group((source[0], Item("tuple")))
    print(first.last(), second.last())
    source.append(Item("after"))
    print(first.last(), len(first.items))
    print(Cache([4]).values[0], Cache((5, 8)).values[1])


run()
