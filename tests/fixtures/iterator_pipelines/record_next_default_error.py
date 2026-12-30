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


def fallback() -> int:
    print("default")
    raise StopIteration("outer")


it = Counter(1)
try:
    print(next(it, fallback()))
except StopIteration as error:
    print(error)
print(next(it))
