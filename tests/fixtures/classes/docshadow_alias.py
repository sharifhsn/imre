class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
other = a
other.__doc__ = "on alias"
print(a.n, a.__doc__, Archive.__doc__)
