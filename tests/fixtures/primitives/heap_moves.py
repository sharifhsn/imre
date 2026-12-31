"""Integer heap sifts, including guards that fail after a successful move."""


def down(
    keys: list[int], labels: list[int], start: int, end: int, last: int, old: int
) -> int:
    root = start
    child = old
    while 2 * root + 1 < end:
        child = root * 2 + 1
        if child + 1 < end and keys[child + 1] < keys[child]:
            child += 1
        if keys[child] >= last:
            break
        labels[root] = labels[child]
        keys[root] = keys[child]
        root = child
    else:
        return 100 * child + root
    return -100 * child - root


def up(keys: list[int], root: int, end: int, last: int) -> int:
    child = -73
    while root + root + 1 < end:
        child = 1 + (root + root)
        if 1 + child < end and keys[1 + child] > keys[child]:
            child = 1 + child
        if keys[child] <= last:
            break
        keys[root] = keys[child]
        root = child
    return 100 * child + root


def mirrored(keys: list[int], labels: list[int], end: int, last: int) -> int:
    root = 0
    while root * 2 + 1 < end:
        child = root * 2 + 1
        if child + 1 < end and keys[child + 1] > keys[child]:
            child += 1
        if keys[child] <= last:
            break
        keys[root] = keys[child]
        labels[root] = labels[child]
        root = child
    return root


def exercise(
    start: int, size: int, stop: int, giant: int, index: int, length: int, alias: bool
) -> None:
    data = [19, 2, 2, 7, 4, 8, 0, 3, 9, 5, 5, 9, 6]
    names = [1] * length
    for i in range(length):
        names[i] = 73 + i
    if index >= 0:
        data[index] = giant
    if index < -1:
        names[-index - 2] = giant
    labels = data if alias else names
    try:
        print(down(data, labels, start, size, stop, giant))
    except IndexError as exc:
        print(str(exc))
    print(data, labels)
    try:
        print(up(data, start, size, -stop))
    except IndexError as exc:
        print(str(exc))
    print(data)
    try:
        print(mirrored(data, labels, size, -stop))
    except IndexError as exc:
        print(str(exc))
    print(data, labels)


big = 1 << 107
for s in [0, 1, 3, 13, big]:
    for n in [-1, 0, 1, 2, 5, 10, 13, 14, big]:
        for bound in [1, 2, 4, 6, 10, big]:
            exercise(s, n, bound, big, -1, 13, False)

for at in range(-14, 13):
    exercise(0, 13, 11, big, at, 13, False)
    exercise(0, 13, 11, -big, at, 13, False)
    exercise(0, 13, 11, -big, at, 13, True)

for length in range(14):
    exercise(0, 13, 11, big, -1, length, False)
exercise(-1, 13, -1000, big, -1, 13, False)
exercise(-big, 13, 11, big, -1, 13, False)
