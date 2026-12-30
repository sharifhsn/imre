class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n


def modify(text: str | None) -> None:
    Archive.__doc__ = text


a = Archive()
modify("late")
print(a.__doc__)
modify(None)
print(a.__doc__)
