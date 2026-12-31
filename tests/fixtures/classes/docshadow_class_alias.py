class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n


Selected = Archive
a = Archive()
Selected.__doc__ = "alias"
print(a.__doc__, Archive.__doc__)
