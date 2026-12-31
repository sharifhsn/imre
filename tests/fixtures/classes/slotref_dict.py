import weakref


class Parent:
    pass

class Thing(Parent):
    __slots__ = ()

item = Thing()
try:
    view = weakref.proxy(item)
    print("view", type(view) is weakref.ProxyType)
except TypeError as exc:
    print(str(exc))
