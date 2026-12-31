from __future__ import annotations

from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Iterable as Rows, Iterator, Sequence


def tally(values: Rows[int]) -> int:
    result = 0
    for item in values:
        result += item
    return result


def relay(values: Sequence[int]) -> None:
    print(len(values), tally(values))


def doubled(values: list[int]) -> Iterator[int]:
    for item in values:
        yield item * 2


class Group:
    def names(self, base: int) -> Iterator[int]:
        yield base
        yield base + 1


relay([2, 4])
relay((1, 3, 5))
print(tally([11]), tally((3, 7)))
print(list(doubled([3, 6])))
print(list(Group().names(5)))
