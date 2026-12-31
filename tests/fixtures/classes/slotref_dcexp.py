import weakref
from dataclasses import dataclass


@dataclass
class Thing:
    __slots__ = ('tag',)
    tag: int

item = Thing(3)
try:
    view = weakref.proxy(item)
    print("view", type(view) is weakref.ProxyType)
except TypeError as exc:
    print(str(exc))
