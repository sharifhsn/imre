from collections.abc import Collection
from typing import Collection as Values


def limit(lines: Collection[tuple[int, int]]) -> Values[tuple[int, int]]:
    if not lines:
        return []
    active: list[tuple[int, int]] = []
    for start, end in lines:
        if start <= end:
            active.append((start, end))
    return active


def size(lines: Collection[tuple[int, int]] = ()) -> int:
    if lines:
        lines = limit(lines)
    total = 0
    for start, end in lines:
        total += end - start + 1
    return total


def forward(values: Values[int]) -> Collection[int]:
    return values


print(size(), size(()), size([]))
print(size(((1, 4), (7, 6))), size([(2, 8), (23, 25)]))
source = [7, 8]
view = forward(source)
source.append(9)
print(len(view), len(forward((0, 1))))
