class Marker:
    """First line
        Indented note
    """
    def __init__(self) -> None:
        self.level = 1


class Default(Marker):
    pass


class Manual(Marker):
    """Discarded by assignment"""
    __doc__ = "explicit"


print(Marker.__doc__, Default.__doc__, Manual.__doc__)
a = Marker()
b = Manual()
c = Default()
print(a.__doc__, b.__doc__, c.__doc__)
a.__doc__ = None
b.__doc__ = "local"
Marker.__doc__ = "changed"
Manual.__doc__ = None
print(a.__doc__, b.__doc__, Marker.__doc__, Manual.__doc__, c.__doc__)
del a.__doc__
del b.__doc__
print(a.__doc__, b.__doc__, c.__doc__, __debug__)
