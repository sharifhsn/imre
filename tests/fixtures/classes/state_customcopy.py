import copy


class Sample:
    def __init__(self, name: str, size: int):
        self.name = name
        self.size = size

    def __getstate__(self) -> tuple[str, int]:
        return (self.name, self.size)

    def __setstate__(self, state: tuple[str, int]) -> None:
        self.name = state[0]
        self.size = state[1]

    def __copy__(self) -> "Sample":
        return Sample("own", self.size)


x = Sample("λ", 4)
print(copy.copy(x).__getstate__())
