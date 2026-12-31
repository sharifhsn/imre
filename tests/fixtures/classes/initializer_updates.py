class Checksum:
    def __init__(self, keys: list[int]) -> None:
        self.keys = keys
        self.values: set[int] = set()
        self.current = 0
        for item in self.keys:
            self.current ^= item
        self.count = len(self.keys)
        self.values.clear()
        self.values.add(self.current)


class Accumulator:
    def __init__(self, n: int, start: int) -> None:
        self.total = start
        while n > 0:
            if n % 2 == 1:
                self.total += n
            else:
                self.total -= n
            n -= 1
        self.negative = self.total < 0


def exercise(keys: list[int]) -> None:
    value = Checksum(keys)
    print(value.count, value.current, value.keys is keys, value.current in value.values)
    record = Accumulator(len(keys), value.current)
    print(record.total, record.negative)


exercise([])
exercise([0, 1, 2])
exercise([1 << 127, -31, -(1 << 98), 44])
