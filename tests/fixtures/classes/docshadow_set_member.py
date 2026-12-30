class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n

    def __call__(self) -> str | None:
        return self.__doc__


a = Archive()
b = Archive()
a.__doc__ = "custom"
print(a(), b(), Archive.__doc__)
