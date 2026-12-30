def exercise(start: int, stop: int, step: int, count: int) -> None:
    items = [0, 1, 2, 3, 4]
    repl = [9, 8, 7, 6, 5, 4][:count]
    try:
        items[start:stop:step] = repl
    except ValueError as error:
        print(str(error))
    print(items)


for start in [-32, -5, -3, -1, 0, 1, 3, 5, 9]:
    for stop in [-22, -5, -3, -1, 0, 1, 3, 5, 9]:
        for step in [-9, -2, -1, 0, 1, 2, 8]:
            for count in range(7):
                exercise(start, stop, step, count)
