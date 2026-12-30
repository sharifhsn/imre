"""A yielded batch can be typed from a range cursor and an inferred input."""


def blocks(n, value, capacity=3):
    pending = []
    for i in range(1, n + 1):
        pending.append((i, value))
        if len(pending) == capacity:
            yield pending
            pending = []
    if len(pending) > 0:
        yield pending


def exercise(n: int, key: int) -> None:
    for batch in blocks(n, key):
        print(len(batch))
        for row in batch:
            print(row[0], row[1])


for size in [0, 1, 2, 3, 6, 14]:
    exercise(size, 1 << 108)
    exercise(size, -14)
