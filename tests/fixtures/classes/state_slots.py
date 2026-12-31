class Sample:
    __slots__ = ("name", "size")

    def __init__(self, name: str, size: int):
        self.name = name
        self.size = size

    def __getstate__(self) -> tuple[str, int]:
        return (self.name, self.size)

    def __setstate__(self, state: tuple[str, int]) -> None:
        self.name = state[0]
        self.size = state[1]


x = Sample("λ", 4)
original = x.__getstate__()
print(original)
x.__setstate__(("changed", 152))
print(x.name, x.size)
x.__setstate__(original)
print(x.__getstate__())
