def identity(lo: int, hi: int) -> None:
    entries: dict[int, int] = {}
    i = 300
    for i in range(lo, hi):
        entries[i] = i
    print(i, len(entries), sum(entries.values()), list(entries)[:4])
    if entries:
        entries[lo] += 1 << 120
        entries.pop(hi - 1)
        entries[hi - 1] = 11
        print(len(entries), entries[lo], list(entries)[-3:])


def fill(entries: dict[int, int], lo: int, hi: int) -> int:
    k = -28
    for k in range(lo, hi):
        entries[k] = -11
    return k


for first in [-(1 << 100), -(1 << 62), -5, 0, 20, (1 << 62) - 17, 1 << 85]:
    for count in [-1, 0, 1, 15, 16, 17, 35]:
        identity(first, first + count)
        data: dict[int, int] = {}
        print(fill(data, first, first + count), list(data)[:2], sum(data.values()))
        data[first] = 33
        print(fill(data, first - 1, first + count), list(data)[:2], sum(data.values()))


def dictionary(n: int) -> dict[int, int]:
    return {i: i for i in range(n)}


print(sum(dictionary(1013).values()))
