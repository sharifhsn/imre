"""An indexed store can outlive an owner replaced by its index or increment."""


def touch(rows: list[list[int]], i: int, j: int, step: int) -> int:
    rows[i][j] += step
    rows[i][j] = rows[i][j] - 1
    return rows[i][j ^ (step & 1)]


def replace(rows: list[list[int]]) -> int:
    rows[0] = [31, 37]
    return 1


def changing(rows: list[list[int]], before: list[int]) -> None:
    rows[0][replace(rows)] = 43
    print(before, rows[0])
    rows[0] = before
    rows[0][1] += replace(rows)
    print(before, rows[0])
    rows[0] = before
    rows[0][1] = replace(rows)
    print(before, rows[0])


def sole_owner(value: int) -> None:
    rows = [[value, -value]]
    rows[0][replace(rows)] = value
    print(rows[0])
    rows[0][0] += replace(rows)
    print(rows[0])
    print(rows[0][replace(rows)])


def assign(items: list[int], slot: int, value: int) -> None:
    try:
        items[slot] = value
    except IndexError as error:
        print(str(error))
    print(items)


def exercise() -> None:
    big = 1 << 100
    cells = [big, -big, 2, 3]
    rows = [cells, cells]
    for step in [0, 1, big, -big]:
        for i in [0, -1, 1, -2, 2, big]:
            for j in [0, 1, -1, -4, -5, 4, big]:
                try:
                    print(touch(rows, i, j, step))
                except IndexError:
                    print("index")
                print(cells)
    changing(rows, cells)
    sole_owner(big)
    for slot in [0, -1, -4, 4, -5, 2**62, -(2**63), 2**63, big, -big]:
        assign(cells, slot, big + slot)
        assign([], slot, big)


exercise()
