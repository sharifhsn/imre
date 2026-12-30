"""Length-only filters, saved candidates and side effects on rejected rows."""


def fits(rows: list[list[int]], free: int, budget: int) -> bool:
    total = 1
    for row in rows:
        cost = len(row) - free
        if cost > 0:
            total += cost
    return total <= budget


def compact(rows: list[list[int]], limit: int) -> bool:
    total = 0
    for row in rows:
        total += len(row)
    return limit > total


def offer(rows: list[list[int]], free: int, budget: int):
    for i, part in enumerate(rows):
        candidate = rows[:i] + [[i] + part] + rows[i + 1 :]
        if fits(candidate, free, budget):
            yield candidate
    candidate = [[-2, -1]] + rows
    if fits(candidate, free, budget):
        yield candidate


def shorten(rows: list[list[int]], stop: int, extra: list[int], limit: int):
    packet = rows[:stop] + [extra]
    if compact(packet, limit):
        yield packet


def observed(rows: list[list[int]], budget: int):
    packet = [[], [1]] + rows
    if fits(packet, 0, budget):
        yield packet
    print("after", len(packet), packet[0], packet[-1])


def change(rows: list[list[int]], count: int) -> bool:
    rows[0].append(count)
    return count > 0


def checked(rows: list[list[int]], n: int):
    packet = rows + [[n]]
    if change(packet, n):
        yield packet


def exercise(width: int) -> None:
    values: list[list[int]] = []
    for i in range(width):
        values.append([i] * (i % 5))
    large = 1 << 86
    for limit in [-2, 0, 2, 7, 1000, large, -large]:
        for free in [-large, -1, 0, 2, 9, large]:
            result = 0
            for output in offer(values, free, limit):
                output[0].append(limit)
                result += len(output) + len(output[0])
                if width > 0 and len(output[0]) > 20:
                    break
            print(width, limit, free, result)
        for end in [-large, -1, 0, 2, 64, 65, large]:
            for chosen in shorten(values, end, [3, 4], limit):
                print(end, len(chosen), chosen[-1])
    for limit in [0, 10]:
        for saved in observed(values, limit):
            saved[0].append(limit)
            print("before", saved[0])
        for saved in checked(values, limit):
            print("changed", saved[0])
    for row in values:
        print(row)


for size in [0, 1, 4, 7, 64, 65]:
    exercise(size)
