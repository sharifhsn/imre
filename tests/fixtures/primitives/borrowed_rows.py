"""Updating integer work arrays while walking unrelated or aliased data."""


class Row:
    name: str
    labels: list[str]

    def __init__(self, name: str, labels: list[str]) -> None:
        self.name = name
        self.labels = labels


def advance(work: list[int]) -> None:
    work.append(work.pop() + 1)
    work[0] += 5


def scan(rows: list[Row], work: list[int]) -> int:
    sizes: dict[str, int] = {}
    for row in rows:
        advance(work)
        sizes[row.name] = len(row.labels)
        for label in row.labels:
            sizes[label] = work[0]
    total = 0
    for name, size in sizes.items():
        total += len(name) + size
    return total


class Buffer:
    values: list[int]

    def __init__(self, values: list[int]) -> None:
        self.values = values


def sharing(rows: list[Buffer], work: list[int]) -> int:
    total = 0
    for row in rows:
        for x in row.values:
            advance(work)
            total += x
    return total


numbers = [10**65, -2, 10**50]
print(scan([Row("a", ["x", "y"]), Row("x", ["a"])], numbers), numbers)
print(sharing([Buffer(numbers), Buffer(numbers)], numbers), numbers)


def observe_index(rows: list[list[int]], at: int) -> None:
    try:
        print(len(rows[at]), rows[at][0])
        rows[at].append(at)
    except IndexError as error:
        print(str(error))


def visit(rows: list[list[int]]) -> None:
    for at in [0, 2, 3, -1, -3, -4, 2**62, -(2**90), 2**100]:
        observe_index(rows, at)
    print(rows)


visit([[4], [5], [6]])
visit([[7], [8], [9], [10], [11]])
visit([])
