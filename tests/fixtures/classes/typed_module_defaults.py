"""Typed defaults share their original object across all forms of direct call."""

from pathlib import Path


def directory() -> Path:
    return Path("root")


ROOT = directory()
VALUES = [1, 2]


def append(value: int, items: list[int] = VALUES) -> int:
    items.append(value)
    return len(items)


class Store:
    def __init__(self, items: list[int] = VALUES):
        self.items = items

    @classmethod
    def path(cls, root: Path = ROOT) -> Path:
        return root / "file.txt"

    def update(self, items: list[int] = VALUES) -> None:
        items[0] += 10


print(Store.path(), Store.path(Path("other")))
first = Store()
second = Store([0])
print(append(3), first.items, second.items)
second.update()
first.update(items=second.items)
print(first.items, second.items, VALUES)
