class Item:
    def __init__(self, value: int) -> None:
        self.value = value


class Filled(Item):
    def extra(self) -> int:
        return self.value + 1


class Store:
    def __init__(self, item: Item) -> None:
        self.rows: list[tuple[int, Item]] = [(1, item)]

    def add(self, item: Item) -> None:
        self.rows.append((2, item))


class Specialized(Store):
    rows: list[tuple[int, Filled]]

    def total(self) -> int:
        result = 0
        for index, item in self.rows:
            result += index * item.value
        return result


s = Specialized(Filled(7))
s.add(Item(8))
print(s.total())
