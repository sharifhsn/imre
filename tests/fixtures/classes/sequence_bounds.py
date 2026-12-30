from typing import Any, Sequence


class Item:
    def __init__(self, name: str) -> None:
        self.name = name


class Read:
    def __init__(self, values: Sequence[type[Any] | Item]) -> None:
        self.size = len(values)
        try:
            print(values[self.size] is int)
        except IndexError as error:
            print(str(error))


print(Read((int,)).size)
values: list[type[Any] | Item] = [int]
print(Read(values).size)
