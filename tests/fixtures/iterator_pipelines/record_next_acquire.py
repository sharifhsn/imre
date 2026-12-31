class Counter:
    def __init__(self, stop: int):
        self.limit = stop
        self.at = 0

    def __iter__(self) -> "Counter":
        print("iter", self.at)
        raise StopIteration("acquisition")

    def __next__(self) -> int:
        print("pull", self.at)
        if self.at >= self.limit:
            raise StopIteration("done")
        self.at += 1
        return self.at


try:
    for n in Counter(1):
        print(n)
except StopIteration as exc:
    print("propagated", exc)
