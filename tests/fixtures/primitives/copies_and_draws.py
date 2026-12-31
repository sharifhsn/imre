"""Check both sides of inline storage, vector tails and MT refill boundaries."""

import random


def observe(seed: int) -> None:
    random.seed(seed)
    print(random.getrandbits(32))
    total = 0
    for n in range(1300):
        sample = int(random.random() * 9007199254740992)
        total ^= sample
        if n in (0, 1, 310, 311, 312, 621, 622, 623, 624, 1247, 1248):
            print(n, sample)
    print(total, random.getrandbits(64))


def copy_row(n: int) -> None:
    values = list(range(n))
    first = values.copy()
    if n:
        values[-1] = -1
    print(len(first), sum(first), first[1:9])
    for j in [0, 1, n // 2, n - 1]:
        if 0 <= j < n:
            values[j] = 1 << 130
            row = values[:]
            middle = values[1:n - 1]
            tail = values[::-2]
            values[j] = j
            print(row[j], sum(middle), sum(tail))
            del row[:]
            print(len(row), values[j])


for seed in (0, 741, -321, 1 << 85):
    observe(seed)
for size in (0, 1, 4, 5, 31, 32, 33, 64, 65, 976):
    copy_row(size)
