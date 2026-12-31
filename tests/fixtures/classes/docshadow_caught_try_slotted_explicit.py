class Archive:
    __doc__ = "custom"
    __slots__ = ("n",)
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
try:
    a.__doc__ = "manual"  # ty: ignore[missing-slot]
except AttributeError as e:
    print("write", str(e))
try:
    del a.__doc__
except AttributeError as e:
    print("delete", str(e))
print(Archive.__doc__, a.__doc__)
