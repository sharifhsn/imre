class Archive:
    """Owner key"""
    __slots__ = ("n",)
    def __init__(self, n: int = 1) -> None:
        self.n = n


def record() -> Archive:
    print("receiver")
    return Archive()


def rhs() -> str | None:
    print("value")
    return "yes"


try:
    record().__doc__ = rhs()  # ty: ignore[missing-slot]
except AttributeError as err:
    print(str(err))
print(record().__doc__)
