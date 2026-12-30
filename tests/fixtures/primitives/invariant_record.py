"""Only reuse a fresh result when the consuming loop cannot alter or share it."""


class Sample:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value


class Totals:
    amount: int
    first: int | None

    def __init__(self, amount: int, first: int | None) -> None:
        self.amount = amount
        self.first = first


def collect(rows: list[Sample], minimum: int) -> Totals:
    if minimum < 0:
        raise ValueError("negative")
    total = 0
    first: int | None = None
    for row in rows:
        if row.value >= minimum:
            if first is None:
                first = row.value
            total += row.value
    return Totals(total, first)


def repeat(rows: list[Sample], minimum: int, n: int) -> int:
    snapshot = Totals(7, None)
    checksum = 0
    try:
        for i in range(n):
            snapshot = collect(rows, minimum)
            checksum += snapshot.amount + i
    except ValueError:
        print("failed")
    print(snapshot.first, snapshot.amount)
    return checksum


for count in [-1, 0, 1, 7]:
    print(repeat([Sample(1), Sample(10**41), Sample(-9)], 1, count))
    print(repeat([Sample(1)], 9, count))
    print(repeat([], -1, count))
