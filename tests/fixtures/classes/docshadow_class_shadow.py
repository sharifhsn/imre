class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
a.__doc__ = None
Archive.__doc__ = "fresh"
print(a.__doc__, Archive.__doc__)
del a.__doc__
print(a.__doc__)
