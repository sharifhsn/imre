class Sample:
    def __init__(self, name: str, size: int):
        self.name = name
        self.size = size

    def __getstate__(self) -> tuple[str, int]:
        return (self.name, self.size)

    def __setstate__(self, state: tuple[str, int]) -> None:
        if state[1] < 0:
            raise ValueError("size")
        self.name = state[0]
        self.size = state[1]


x = Sample("λ", 4)
try:
    x.__setstate__(("wrong", -1))
except ValueError as exc:
    print(str(exc))
print(x.name, x.size)
