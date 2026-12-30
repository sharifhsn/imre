def mapped_row(row: str) -> None:
    a, b, c = -1, -2, -3
    try:
        a, b, c = map(int, row.split())
    except ValueError as error:
        print(error)
    print(a, b, c)


for row in [
    "",
    "2 3",
    "2 bad",
    "bad 3 4 bad2",
    "2 3 4 bad",
    "2 3 4 5 bad",
    "  +１２\u2003-1_0\x1c" + str(1 << 100) + "\n",
]:
    mapped_row(row)


def store(row: str) -> None:
    box = [-1, -2]
    # The first store determines the index of the second one.
    try:
        box[0], box[box[0]] = map(int, row.split())
    except ValueError as error:
        print(error)
    print(box)


store("1 9")
store("1 bad")
store("1 9 bad")
