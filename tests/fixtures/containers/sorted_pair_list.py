"""Signed, repeated and wide keys in a sorted list of private pairs."""


def visit(keys: list[int], reverse: bool) -> None:
    items: list[tuple[int, int]] = []
    a = items
    for key in keys:
        for other in keys:
            items.append((key, other))
    a.sort(reverse=reverse)
    print(len(items))
    if len(a):
        saved = items[0]
        last = items[-1]
        for row in items:
            print(row[1])
        a.append((0, -1))
        items.sort(reverse=not reverse)
        for head in a:
            print(head[0])
        a = []
        a.append((-9, -4))
        a.sort()
        print(saved[1], last[0], len(items), len(a))
    try:
        missing = items[len(items)]
        print(missing[1])
    except IndexError:
        print("past end")


def escape(n: int) -> None:
    rows: list[tuple[int, int]] = []
    for i in range(n):
        rows.append((i % 2, -i))
    rows.sort()
    for row in rows:
        print(row, row[0] + row[1])


big = 1 << 101
small = 1 << 30
for data in [
    [],
    [1],
    [-1, -2],
    [5, -8, -3, 5, 0, 3],
    [small - 1, -small, 0, -1, 1, -small],
    [-small - 1, small, 1, -1, small + 1],
    [-big, 0, big, 5, 8, 5, -big, 1 << 62],
]:
    visit(data, True)
    visit(data, False)
    escape(len(data))
