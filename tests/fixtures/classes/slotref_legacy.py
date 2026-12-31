import weakref


class Parent:
    __slots__ = ("value",)

    def __init__(self, value: int):
        self.value = value

class Thing(Parent):
    __slots__ = ()

item = Thing(-5)
try:
    view = weakref.proxy(item)
    print("view", type(view) is weakref.ProxyType)
except TypeError as exc:
    print(str(exc))
