def add(xs: list[int], x: int) -> int:
    xs.append(x)
    return x


def scan(stop: int) -> None:
    seen: list[int] = []
    first = 17
    second = -19
    for first, second in [(-1, 0), (1, 0), (0, -1), (0, 1)]:
        if first == stop:
            break
        if first == 0 and second == -1:
            continue
        seen.append(10 * first + second)
        first = 64
    else:
        seen.append(-10)
    print(first, second, seen)
    for x, x in [(1, 2), (3, 4), (-3, -4)]:
        print(x)
    for [a, b, c, d] in [(7, -2, 5, 1), (-4, 0, 8, 3)]:
        print(a, b, c, d)
    for u, v in ((-5, -3), (10, 17), (19, 45)):
        print(u * v)
    for i, j in [(add(seen, 1), add(seen, 2)), (add(seen, 3), add(seen, 4))]:
        print(i, j, seen)
        break
    for i, j in [(1, 2), (2**70, -3)]:
        print(i, j)
    i = 11
    for i, j in [(1, 0), (2, i)]:  # noqa: B020 - list creation must snapshot i
        print(i, j)
    rows = [(0, 1), (1, 2), (2, 3)]
    for i, j in rows:
        if i == 0:
            rows.append((7, 19))
        print(i, j)


for boundary in [-1, 0, 1, 2]:
    scan(boundary)
