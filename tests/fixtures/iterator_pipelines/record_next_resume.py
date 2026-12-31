class Counter:
    def __init__(self, stop: int):
        self.limit = stop
        self.at = 0

    def __iter__(self) -> "Counter":
        print("iter", self.at)
        return self

    def __next__(self) -> int:
        print("pull", self.at)
        self.at += 1
        if self.at == 2:
            raise StopIteration("temporary")
        return self.at


it = Counter(6)
print(next(it, -1), next(it, -1), next(it, -1))
