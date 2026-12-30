import weakref
import abc


class Parent(abc.ABC):
    __slots__ = ()

class Thing(Parent):
    __slots__ = ("value",)

    def __init__(self, value: int):
        self.value = value

item = Thing(42)
try:
    view = weakref.proxy(item)
    print("view", type(view) is weakref.ProxyType)
except TypeError as exc:
    print(str(exc))
