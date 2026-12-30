import weakref


class Thing:
    __slots__ = ("value",)

    def __init__(self, value: int):
        self.value = value


def create(item: Thing) -> Thing:
    print("first", item.value)
    return item

item = Thing(20)
try:
    weakref.proxy(create(item))
    print("live")
except TypeError as exc:
    print(str(exc))
