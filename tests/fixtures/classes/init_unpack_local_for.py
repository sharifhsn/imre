class Reader:
    queue: list[tuple[int, str]]
    code: int
    label: str

    def __init__(self, data: list[tuple[int, str]]):
        self.queue = data
        self.load()

    def load(self) -> None:
        pair = self.queue[0]
        for item in self.queue:
            if item[0] > 0:
                pair = item
                break
        self.code, self.label = pair


read = Reader([(-1, "ignore"), (10, "alpha"), (11, "beta")])
print(read.code, read.label, len(read.queue))
