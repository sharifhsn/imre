class Counter:
    def __init__(self, stop: int):
        self.limit = stop
        self.at = 0

    def __iter__(self) -> "Counter":
        print("iter", self.at)
        return self

    def __next__(self) -> tuple[int, str]:
        print("pull", self.at)
        if self.at >= self.limit:
            raise StopIteration("done")
        self.at += 1
        return self.at, 'item-' + str(self.at)


for n, value in Counter(3):
    print(n, value)
