"""A read-only interface must keep its original, mutable default owner."""

from collections.abc import Collection

values = {12, 15}


def total(items: Collection[int] = values) -> int:
    result = 0
    for value in items:
        result += value
    return result


def count(items: Collection[int] = [1, 2, 3]) -> int:
    return len(items)


def run() -> None:
    print(total(), total((23, 13)), count(), count([1]))
    values.add(30)
    print(total(), total({8}), total([1, 2, 7]))


run()
