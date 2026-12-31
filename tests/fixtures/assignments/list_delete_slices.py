def bounds(values: list[str], name: str, n: int) -> int:
    print(name)
    values.append(name)
    return n


items = ["a", "b", "c"]
visible = items
del items[bounds(items, "start", 1):bounds(items, "end", -1):bounds(items, "step", 2)]
print(visible)
del items[::-2]
print(items)
del items[:]
print(visible)
big = 100000000000000000000000000000000000000
for start in [-big, -4, 0, 3, 9, big]:
    for stop in [-big, -4, 0, 5, big]:
        for stride in [-big, -3, -1, 0, 1, 2, big]:
            numbers = [0, 1, big, 3, 4, 5, 6, 7]
            try:
                del numbers[start:stop:stride]
            except ValueError as exc:
                print(str(exc))
            print(numbers)
rows = [["a"], ["b"], ["c"], ["d"], ["e"]]
saved = rows[2]
del rows[::2]
print(len(rows), rows[0], rows[1], saved)
del rows[::-1]
print(len(rows))
