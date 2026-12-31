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


source = Counter(2)
other = iter(source)
print(other is source, next(other), next(source))
try:
    next(other)
except StopIteration as exc:
    print("stopped", str(exc))
