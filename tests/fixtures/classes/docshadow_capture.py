class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
def fill(x: Archive) -> None:
    x.__doc__ = "ok"


fill(a)
print(a.n, a.__doc__, Archive.__doc__)
