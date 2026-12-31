class Reader:
    queue: list[tuple[int, str]]
    code: int
    label: str

    def __init__(self, data: list[tuple[int, str]]):
        self.queue = data
        self.load()

    def load(self) -> None:
        first, (self.code, self.label) = 4, (12, "nested")


read = Reader([(-1, "ignore"), (10, "alpha"), (11, "beta")])
print(read.code, read.label, len(read.queue))
