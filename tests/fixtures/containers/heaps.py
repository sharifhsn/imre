import heapq as h
from heapq import heappush, heappop, heapify, merge


def mutate() -> None:
    huge = 2**110
    a = [4, 9, huge, 2, 1, 7, 7, -huge]
    alias = a
    print(heapify(a), alias)
    print(heappush(a, 0), heappop(alias), h.heapreplace(a, -1))
    print(h.heappushpop(a, -4), h.heappushpop(a, huge), alias)
    print(h.heapify_max(a), alias)
    print(h.heappush_max(a, 8), h.heappop_max(alias), h.heapreplace_max(a, 6))
    print(h.heappushpop_max(a, huge), h.heappushpop_max(a, -huge), a)
    for n in [-huge, 0, 1, 3, 7, huge]:
        print(h.nlargest(n, a), h.nsmallest(n, a), alias)
    while a:
        print(h.heappop_max(alias))
    print(h.heappushpop(a, huge), alias)
    try:
        heappop(alias)
    except IndexError as e:
        print(e)
    try:
        h.heapreplace_max(alias, 1)
    except IndexError as e:
        print(e)


def priorities() -> None:
    rows = []
    heappush(rows, (10, "α"))
    heappush(rows, (5, "z"))
    heappush(rows, (5, "β"))
    for number, word in h.nsmallest(2, rows):
        print(number, word)
    print(heappop(rows), len(rows))
    words = ["a", "b", "long" * 20, "a"]
    h.heapify_max(words)
    print(h.heapreplace_max(words, "other"), words)
    f = [0.0, -0.0, 1.5, float("nan"), float("-inf")]
    heapify(f)
    print(f, heappop(f))


def streams() -> None:
    a = [0, 2, 4]
    b = [1, 3]
    m = merge(a, b)
    a[0] = -1
    print(next(m))
    b[0] = 8
    a[1] = 0
    print(list(m), list(m))
    print(list(merge()), list(merge(["z", "c"], ["m", "a"], reverse=True)))
    for v in merge([1, 2], [1, 2], [3]):
        print(v)


mutate()
priorities()
streams()
