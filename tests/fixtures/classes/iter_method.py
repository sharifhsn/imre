from collections.abc import Iterator


class Counter:
    def __init__(self, n: int):
        self.n = n

    def __iter__(self) -> Iterator[int]:
        print("start")
        try:
            yield self.n
            yield self.n + 1
        finally:
            print("end")


counter = Counter(3)
items = iter(counter)
print("created")
counter.n = 8
print(next(items))
counter.n = 10
print(next(items))
print(next(items, -1))
for value in counter:
    print(value)
    break
print("done")
