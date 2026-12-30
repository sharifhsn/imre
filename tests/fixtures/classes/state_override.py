class Sample:
    def __init__(self, name: str, size: int):
        self.name = name
        self.size = size

    def __getstate__(self) -> tuple[str, int]:
        return (self.name, self.size)

    def __setstate__(self, state: tuple[str, int]) -> None:
        self.name = state[0]
        self.size = state[1]


class Record(Sample):
    def __getstate__(self) -> tuple[str, int]:
        return (self.name + "!", self.size + 1)


x = Record("λ", 4)
original = x.__getstate__()
print(original)
x.__setstate__(("changed", 152))
print(x.name, x.size)
x.__setstate__(original)
print(x.__getstate__())
