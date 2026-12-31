from typing import Optional


def read(keys: Optional[frozenset[int]]) -> None:
    if keys is None:
        print("absent")
        return
    print(len(keys), bool(keys), 4 in keys, 1 not in keys, sorted(keys))


class Window:
    included = frozenset({42, 30, 42})

    def __init__(self, first: int):
        self.first = first

    def applies(self) -> bool:
        return self.first in self.included


print(Window(42).applies(), Window(4).applies())
read(Window.included)
