from collections.abc import Iterable, Iterator


def padded(rows: Iterable[tuple[str, str]], size: int) -> Iterator[tuple[str, ...]]:
    for row in rows:
        yield row + ("",) * (size - len(row))


def pairs(rows: list[tuple[str, str]], width: int) -> None:
    try:
        for key, value in padded(rows, width):
            print(key, value)
    except ValueError as error:
        print(str(error))


def values(row: tuple[str, ...]) -> None:
    first = "left"
    second = "right"
    try:
        first, second = row
    except ValueError as error:
        print(str(error))
    print(first, second)
    try:
        head, *rest, last = row
        rest.append("ok")
        print(head, rest, last, row)
    except ValueError as error:
        print(str(error))


def make(size: int) -> tuple[str, ...]:
    print("make", size)
    return ("é",) * size


def counted(size: int) -> None:
    x, *middle = make(size)
    print(x, middle)


def aliases(row: tuple[list[int], ...]) -> None:
    first, *others = row
    first.append(300)
    print(len(others), len(row))
    print(first, others[0], others[1], row[0], row[1], row[2])
    others[1].append(400)
    print(first, others[0], row[2])
    others.pop()
    print(len(others), len(row))


pairs([("x", "y"), ("z", "")], 2)
pairs([("a", "b")], 3)
for n in range(6):
    values(make(n))
    if n:
        counted(n)
shared = [1]
aliases((shared,) * 3)
