"""A list, an exact tuple and a record can cross the same read boundary."""

from collections.abc import Sequence


class Item:
    def __init__(self, value: str) -> None:
        self.value = value


def snapshot(values: Sequence[Item]) -> tuple[Item, ...]:
    return tuple(values)


def sizes(values: Sequence[int]) -> tuple[int, ...]:
    copy = tuple(values)
    return copy


def main() -> None:
    data = [Item("one"), Item("two")]
    first = snapshot(data)
    second = snapshot(first)
    print(first is second, first[0] is data[0])
    data[0].value = "changed"
    data[1] = Item("new")
    print(first[0].value, first[1].value, data[1].value)
    blank: list[Item] = []
    print(len(snapshot(blank)))
    exact = (1, 2, 3)
    print(sizes(exact) is exact, sizes([4, 5]), sizes([]))


main()
