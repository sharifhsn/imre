class Reader:
    queue: list[tuple[int, str]]
    code: int
    label: str

    def __init__(self, data: list[tuple[int, str]]):
        self.queue = data
        self.load()

    def load(self) -> None:
        pair = self.queue.pop(0)
        while pair[0] == -1:
            pair = self.queue.pop(0)
        self.code, self.label = pair


class Child(Reader):
    def load(receiver) -> None:
        super().load()
        print(receiver.code)


read = Child([(-1, "ignore"), (10, "alpha"), (11, "beta")])
print(read.code, read.label, len(read.queue))
