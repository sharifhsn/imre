class Archive:
    """Owner key"""
    captured = __doc__
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
Archive.__doc__ = "later"
print(a.captured, a.__doc__)
