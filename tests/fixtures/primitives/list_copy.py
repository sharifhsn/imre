def read(rows: list[list[int]], visits: list[int]) -> list[list[int]]:
    visits.append(len(rows))
    return rows


def exercise() -> None:
    empty: list[int] = []
    grown = empty.copy()
    grown.append(42)
    print(len(empty), grown[0])

    words = [0, 1 << 100, -7]
    backup = words.copy()
    words.clear()
    backup[0] = 11
    print(len(words), backup[0], backup[1], backup.pop())

    labels = ["ab", "cd"]
    snapshot = labels.copy()
    labels[0] = "ef"
    snapshot.append("gh")
    print(" ".join(labels), " ".join(snapshot))

    visits: list[int] = []
    row = [1, 2]
    rows = [row, row]
    other = read(rows, visits).copy()
    other[0].append(3)
    other[1] = [9]
    print(len(visits), visits[0], rows[1][2], other[1][0])
    rows[0] = [7]
    print(rows[0][0], other[0][0], len(rows[1]))
    rows.clear()
    print(other[0].pop(), len(row))


exercise()
