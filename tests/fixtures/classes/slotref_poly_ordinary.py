import weakref


class Parent:
    __slots__ = ()

class Thing(Parent):
    pass


def build() -> Parent:
    return Thing()

item = build()
try:
    view = weakref.proxy(item)
    print("view", type(view) is weakref.ProxyType)
except TypeError as exc:
    print(str(exc))
