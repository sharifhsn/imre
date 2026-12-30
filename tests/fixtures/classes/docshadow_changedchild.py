class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n


class Parcel(Archive):
    """Local"""


a = Archive()
b = Parcel()
Archive.__doc__ = "changed"
print(a.__doc__, b.__doc__)
Parcel.__doc__ = None
a.__doc__ = "local"
print(a.__doc__, b.__doc__, Archive.__doc__, Parcel.__doc__)
del a.__doc__
print(a.__doc__, b.__doc__)
