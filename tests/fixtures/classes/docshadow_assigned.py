class Archive:
    __doc__ = "literal"
    def __init__(self, n: int = 1) -> None:
        self.n = n


class Parcel(Archive):
    pass


print(Archive.__doc__, Parcel.__doc__)
a = Archive()
b = Parcel()
print(a.__doc__, b.__doc__)
b.__doc__ = "local"
print(a.__doc__, b.__doc__, Parcel.__doc__)
del b.__doc__
print(a.__doc__, b.__doc__)
