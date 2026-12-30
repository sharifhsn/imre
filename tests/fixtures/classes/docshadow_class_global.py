class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n


def probe() -> None:
    item = Archive()
    print(item.__doc__)
    item.__doc__ = "seen"
    print(item.__doc__)
    del item.__doc__
    print(item.__doc__)


Archive.__doc__ = "external"
probe()
