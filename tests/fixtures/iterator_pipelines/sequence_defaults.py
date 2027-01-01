"""Forwarding an empty sequence default exposes its real tuple owner."""

from typing import Sequence


class Bucket:
    def __init__(self, value: int) -> None:
        self.value = value

    def __bool__(self) -> bool:
        print("bucket truth")
        return self.value > 0


def inspect_values(items: Bucket | Sequence[int]) -> int:
    if isinstance(items, Bucket):
        return items.value
    print("tuple", isinstance(items, tuple))
    count = 0
    for item in items:
        count += item
    return count


def truth(items: Sequence[int] | Bucket) -> bool:
    return bool(items)


def relay(items: Sequence[int] = ()) -> int:
    if items and inspect_values(items) > 0:
        return len(items)
    return inspect_values(items=items)


def pairs(values: Sequence[tuple[int, int]] | Bucket) -> int:
    if isinstance(values, Bucket):
        return values.value
    result = 0
    for left, right in values:
        result += left + right
    return result


def forward(values: Sequence[tuple[int, int]] = ()) -> int:
    return pairs(values)


def main() -> None:
    blank: list[int] = []
    print(relay(), relay(blank), relay([1, 2]), relay((3, 4)))
    print(truth(Bucket(0)), truth(Bucket(2)), truth(blank), truth((7,)))
    print(forward(), forward([(1, 2), (3, 4)]), forward(((5, 6),)))
    print(inspect_values(Bucket(10)), pairs(Bucket(12)))


main()
