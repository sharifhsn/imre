def run(reverse: bool) -> None:
    first: list[int] = [4, 9]
    second = [4, 9]
    empty: list[int] = []
    values = [
        [4],
        first,
        empty,
        [4, -1],
        [1 << 100, 99],
        [-1 << 100],
        second,
        [4, 9, 0],
        first,
        [4, 10],
        [4, 9, -1],
    ]
    copied = sorted(values, reverse=reverse)
    values.sort(reverse=reverse)
    first[0] = 71
    second[0] = 72
    for group in values:
        print(group)
    for row in copied:
        print(row)
    for row in sorted(values, key=lambda group: group, reverse=not reverse):
        print(row)


def mutate(row: list[int]) -> list[int]:
    if row[0] > 0:
        row[0] = row[0] - 1
    return row


def test() -> None:
    first = [5, 6]
    second = [4, 6]
    third = [4, 5]
    rows = [second, first, second, first, first, third]
    result = sorted(rows, key=mutate)
    print(first, second, third)
    first.append(23)
    second.append(29)
    third.append(37)
    for item in result:
        print(item)
    rows.sort(key=mutate, reverse=True)
    for group in rows:
        print(group)
    print(sorted([9, 0, 3, 2, 5, 4, 3, 8], key=lambda number: [number % 3]))


run(False)
run(True)
test()
