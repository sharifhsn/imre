from typing import Optional


def read(keys: Optional[frozenset[int]]) -> None:
    if keys is None:
        print("absent")
        return
    print(len(keys), bool(keys), 4 in keys, 1 not in keys, sorted(keys))


def run() -> None:
    entries = [3, 1, 9]
    frozen = frozenset(entries)
    entries[0] = 7
    entries.clear()
    read(frozen)
    print(3 in frozen, 7 in frozen)


def test(left: frozenset[int], right: frozenset[int]) -> None:
    print(left == right, left != right, left is right)


def make() -> frozenset[int]:
    return frozenset()


run()
test(frozenset([1, 2, 1]), frozenset([2, 1]))
test(frozenset([1, 3, 1]), frozenset([2, 1]))
a = make()
b = make()
print(a is b, a == b, a is a.copy(), a is frozenset(a), len(a), bool(a))
