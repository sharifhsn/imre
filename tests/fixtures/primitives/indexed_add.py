def accumulate(
    items: list[int], indices: list[int], first: int, stop: int, delta: int
) -> None:
    turn = -13
    at = -17
    try:
        for turn in range(first, stop):
            for at in indices:
                items[at] += delta
        else:  # noqa: PLW0120 - exercise range exhaustion after a batch
            print("end", turn, at)
    except IndexError:
        print("invalid", turn, at)
    print(items)


def dependent(items: list[int], indices: list[int]) -> None:
    for turn in range(3):
        for at in indices:
            items[at] += turn
    for turn in range(3):
        for at in indices:
            items[at] += at
    print(items)


def deplete(items: list[int], at: int) -> None:
    try:
        items[at] -= 1
        print(items)
        items[at] -= -3
        print(items)
        items[at] -= 4611686018427387903
        print(items)
        items[at] -= -4611686018427387904
        print(items)
        items[at] -= 1 << 99
        print(items)
    except IndexError as error:
        print(str(error), items)


def effectful(items: list[int], at: int) -> None:
    try:
        items[at] -= items.pop()
    except IndexError as error:
        print(str(error))
    print(items)


accumulate([3, 4, 5], [0, 1, 1, -1, -2], -3, 7, -2)
accumulate([1, 2], [1, 0, 3], 10, 22, 7)
accumulate([4, 8], [], 0, 4, 3)
accumulate([1, 3], [0], 2, 2, 3)
accumulate([1], [0, 0], -5, -4, 10)
accumulate([(1 << 62) - 3], [0], 1, 5, 1)
accumulate([0, 1 << 80], [1, 1, 0], 0, 3, 1 << 78)
accumulate([1], [0], 1 << 67, (1 << 67) + 3, 2)
shared = [0, 0, 1]
accumulate(shared, shared, 0, 6, 1)
dependent([3, 4, 5], [0, 2, -1, 1])
for index in [0, 1, -1, -2, 2, -3, 1 << 91]:
    deplete([-(1 << 62), (1 << 62) - 1], index)
    effectful([11, 3], index)
