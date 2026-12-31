from typing import Any


def scan(value: Any, items: set[int]) -> None:
    it = iter(value)
    print(isinstance(next(it), int))
    items.add(103)
    try:
        print(next(it))
    except RuntimeError as exc:
        print(str(exc))


numbers = {1, 6, 8}
scan(numbers, numbers)
