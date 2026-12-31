def show(items: list[list[int]]) -> None:
    rows = tuple(map(tuple, items))
    print(rows)
    items[0].append(55)
    print(rows)


show([[1, 2], [3], []])
