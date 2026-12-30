class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n


def report(x: Archive) -> str | None:
    return x.__doc__


a = Archive()
print(report(a))
a.__doc__ = "set"
print(report(a))
del a.__doc__
print(report(a))
