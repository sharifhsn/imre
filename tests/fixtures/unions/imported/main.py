from terrain.widgets import Item
from lab.widgets import Item as Second


def size(value: object | None) -> int:
    if isinstance(value, Item):
        return value.rank
    if isinstance(value, Second):
        return len(value.name)
    return -1


def again(value: object) -> object:
    return value


item = Item(91)
forwards = again(item)
print(size(item), size(forwards), size(Second("é海")), size(None))
print(forwards is item)
