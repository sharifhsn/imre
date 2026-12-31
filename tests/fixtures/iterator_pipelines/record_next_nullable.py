class Sequence:
    def __init__(self, stop: int):
        self.limit = stop
        self.at = 0

    def __iter__(self) -> "Sequence":
        print("iter", self.at)
        return self

    def __next__(self) -> int | None:
        print("pull", self.at)
        if self.at >= self.limit:
            raise StopIteration("done")
        self.at += 1
        if self.at % 2:
            return None
        return self.at


print(next(Sequence(1), 8))
print(next(Sequence(0), 9))
for n in Sequence(3):
    print(n)
