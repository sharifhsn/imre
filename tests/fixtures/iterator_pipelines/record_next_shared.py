class Counter:
    def __init__(self, stop: int):
        self.limit = stop
        self.at = 0

    def __iter__(self) -> "Counter":
        print("iter", self.at)
        return self

    def __next__(self) -> int:
        print("pull", self.at)
        if self.at >= self.limit:
            raise StopIteration("done")
        self.at += 1
        return self.at


it = Counter(5)
for a, b in zip(it, it):
    print(a, b)
print(next(it, -1))
