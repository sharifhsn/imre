def pair(row: tuple[int, int, int]) -> tuple[int, int]:
    return row[0], row[1]


def check(limit: int) -> None:
    rows = [((i % 7) - 4, (i % 5) - 3, i) for i in range(117)]
    rows.append((limit, -1, 117))
    rows.append((-limit - 1, -1, 118))
    rows.append((0, -limit - 1, 119))
    rows.append((0, limit, 120))
    ordered = [pair(row) for row in rows]
    ordered.sort()
    for item in ordered:
        print(item[0], item[1])
    for reverse in [True, False]:
        ranking = sorted(rows, key=pair, reverse=reverse)
        for row in ranking:
            print(row[2])


check((1 << 31) - 1)
check(1 << 31)
check(1 << 90)
