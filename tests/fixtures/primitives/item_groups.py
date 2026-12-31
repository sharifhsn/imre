"""A call or resize after adjacent updates can invalidate every alias."""


def update(keys: list[int], positions: list[int], i: int, j: int, k: int) -> None:
    value = keys[i]
    slot = positions[j]
    keys[slot] = value
    positions[k] = slot
    positions.append(1 << 90)
    print(keys[-1], positions[-1])


def resize(values: list[int]) -> None:
    for i in range(80):
        values.append(i)


def move(values: list[int], alias: list[int], index: int) -> None:
    value = values[index]
    values[index] = 4
    values[0] = value
    resize(alias)
    print(values[index], values[0], values[-1])


for a in [-11, -1, 0, 1, 3, 4, 1 << 80]:
    for b in [-1, 1, 2]:
        left = [1 << 95, 4, -2, -1]
        right = [-1, 1, 17, 0]
        try:
            update(left, right, a, b, a)
        except IndexError as exc:
            print(str(exc))
        print(left, right)
        try:
            update(left, left, a, b, b)
        except IndexError as exc:
            print(str(exc))
        print(left)


items = [1 << 72, 2, 3, 4]
move(items, items, -1)
