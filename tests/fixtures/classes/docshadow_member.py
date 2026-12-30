class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n

    def set_text(self, text: str | None) -> None:
        self.__doc__ = text


a = Archive()
print(a.__doc__)
a.set_text("body")
print(a.__doc__)
a.set_text(None)
print(a.__doc__, Archive.__doc__)
