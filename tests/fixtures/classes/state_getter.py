class Sample:
    def __init__(self, name: str, size: int):
        self.name = name
        self.size = size

    def __getstate__(self) -> tuple[str, int]:
        return (self.name, self.size)


x = Sample("λ", 4)
print(x.__getstate__())
