class Sample:
    def __init__(self, name: str, size: int):
        self.name = name
        self.size = size

    def __getstate__(self) -> tuple[tuple[str, str], bool | None]:
        return ((self.name, str(self.size)), None)

    def __setstate__(self, state: tuple[tuple[str, str], bool | None]) -> None:
        self.name = state[0][0]
        self.size = int(state[0][1])


x = Sample("λ", 4)
state = x.__getstate__()
print(state)
x.__setstate__((("unit", "9"), True))
print(x.name, x.size)
x.__setstate__(state)
print(x.name, x.size)
