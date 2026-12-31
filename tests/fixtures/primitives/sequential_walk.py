def compress(items: list[int], start: int) -> int:
    at = start
    parent = items[at]
    while parent != at:
        at = parent
        parent = items[at]
    while start != at:
        above = items[start]
        items[start] = at
        start = above
    return at


def bump(items: list[int], rounds: int, step: int) -> None:
    i = 0
    while i < rounds:
        j = 0
        while j < rounds:
            items[j] = items[j] + step
            j += 1
        i += 1


def check() -> None:
    for size in (3, 36, 35000):
        items = [1, 2, 2] + [0] * (size - 3)
        print(compress(items, 0), items[:3])
        alias = items
        alias[0] = 1
        bump(items, 1, 0)
        print(compress(alias, 0), items[:3])
        alias[0] = -1
        items[-1] = 2
        print(compress(items, 0), items[:3])
        for wide in (1 << 100, -(1 << 100)):
            items[0] = 1
            bump(alias, 1, 0)
            alias[1] = wide
            try:
                print(compress(items, 0))
            except IndexError:
                print("index", items[:3])
            items[1] = 2


check()
