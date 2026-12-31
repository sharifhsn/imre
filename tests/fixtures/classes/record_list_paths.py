"""A caller can lend a list element across scalar writes and recursive calls."""

from __future__ import annotations


class Item:
    def __init__(self, value: int) -> None:
        self.value = value


class Table:
    def __init__(self, items: list[Item]) -> None:
        self.items = items

    def visit(self, depth: int) -> Item:
        first = self.items[-1]
        for entry in self.items:
            entry.value += 1
        if depth:
            self.visit(depth - 1)
        return first

    def replace(self, contents: list[Item], depth: int) -> None:
        if depth:
            self.replace(contents, depth - 1)
        else:
            contents[0] = Item(100)

    def save(self) -> Item:
        original = self.items[0]
        self.replace(self.items, 2)
        return original

    def reset(self) -> Item:
        last = self.items[-1]
        self.items = []
        return last


def run() -> None:
    table = Table([Item(2**70), Item(5)])
    print(table.visit(3).value)
    print(table.save().value, table.items[0].value)
    print(table.reset().value, len(table.items))
    try:
        table.visit(1)
    except IndexError:
        print("checked")


run()
