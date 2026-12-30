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


def fallback(i: int) -> int:
    print("default", i)
    return -i


source = Counter(1)
print(next(source, fallback(1)), next(source, fallback(2)))
print(next(source, fallback(3)))
