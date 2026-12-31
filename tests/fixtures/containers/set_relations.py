from enum import Enum


class Flag(Enum):
    FIRST = 1
    SECOND = 2


def compare(a: set[int], b: set[int]) -> None:
    print(a < b, a <= b, a > b, a >= b, a == b, a != b)


def update(a: set[int]) -> None:
    alias = a
    a |= {3, 4}
    print(len(alias), 3 in a, 4 in alias)
    a |= alias
    print(a == alias, len(a))


def flags() -> None:
    names = {"first": Flag.FIRST, "second": Flag.SECOND}
    seen: set[Flag] = set()
    known = {Flag.FIRST, Flag.SECOND}
    seen |= {names[s] for s in ["first", "absent"] if s in names}
    print(seen < known, seen <= known, known > seen, known >= seen)


def run() -> None:
    small = {1, 2}
    large = {2, 3, 1, 1 << 94}
    empty: set[int] = set()
    compare(small, small)
    compare(empty, small)
    compare(small, large)
    compare(large, small)
    compare({1, 5}, large)
    compare(large, {1, 2, 3, 1 << 94})
    large.clear()
    large.add(1)
    compare(large, small)
    update(small)
    print({1} < small <= {1, 2, 3, 4})
    words = {"a", "b"}
    words |= {"b", "c"}
    print({"a", "c"} < words, words >= {"c"}, words < {"e", "b", "a"})
    flags()


run()
