class Item:
    name: str

    def __init__(self, name: str) -> None:
        self.name = name


values: set[Item] = set()
first = Item("a")
second = Item("a")
values.add(first)
print(len(values), first in values, second in values)
first.name = "b"
values.add(first)
print(len(values), first in values, second in values)
values.add(second)
print(len(values), second in values)
values.discard(first)
print(len(values), first in values, second in values)
