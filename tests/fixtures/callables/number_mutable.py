from typing import Callable


def make(v: list[int]) -> Callable[[], int]:
    def read() -> int:
        return v[0]

    return read


print(make([1])())
items = [32]
first = make(items)
second = make(items)
items[0] = 2**80
print(first(), second())
items.append(5)
items.pop(0)
print(first(), second())
items = [77]
print(first(), second(), make(items)())
