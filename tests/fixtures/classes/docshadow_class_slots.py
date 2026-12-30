class Archive:
    """Owner key"""
    __slots__ = ("n",)
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
print(a.__doc__, Archive.__doc__)
Archive.__doc__ = "new"
print(a.__doc__, Archive.__doc__)
Archive.__doc__ = None
print(a.__doc__, Archive.__doc__)
