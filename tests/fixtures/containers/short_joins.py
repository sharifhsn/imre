def surround(rows: list[list[int]], row: list[int], a: int, b: int) -> list[list[int]]:
    return rows[:a] + [row] + rows[b:]


def prepend(x: int, values: list[int]) -> list[int]:
    return [x] + values


def front(row: list[int], rows: list[list[int]]) -> list[list[int]]:
    return [row] + rows


def run() -> None:
    wide = 1 << 100
    first = [wide]
    rows = [first, [2], first, [-wide]]
    for a, b in [(0, 0), (1, 1), (-2, -1), (4, 2), (wide, -wide), (-wide, wide)]:
        result = surround(rows, first, a, b)
        print(result)
        result.clear()
        print(len(rows))
    saved = surround(rows, first, 3, 0)
    more = front(first, rows)
    rows.clear()
    first[0] += 5
    print(saved)
    print(more)
    print(front(first, rows))
    print(surround(rows, first, wide, wide))
    print(prepend(wide, []))
    print(prepend(-wide, first))
    for n in [3, 4, 4095, 4096, 4100]:
        tail = list(range(n))
        out = prepend(wide, tail)
        tail[0] = -1
        print(len(out), out[0], out[1], out[-1])
    many = [first for i in range(2050)]
    print(len(surround(many, first, wide, -wide)))


run()
