class Alpha:
    __slots__ = ("n",)
    n: int

    def __init__(self, n: int):
        self.n = n


class Beta:
    __slots__ = ("m",)
    m: str

    def __init__(self, m: str):
        self.m = m
