class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
a.__doc__, a.n = "yes", 9
print(a.n, a.__doc__, Archive.__doc__)
