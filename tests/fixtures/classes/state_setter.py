class Sample:
    def __init__(self, name: str, size: int):
        self.name = name
        self.size = size

    def __setstate__(self, state: tuple[str, int]) -> None:
        self.name = state[0]
        self.size = state[1]


x = Sample("λ", 4)
x.__setstate__(("changed", 6))
print(x.name, x.size)
