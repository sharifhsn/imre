from typing import Optional


def read(keys: Optional[frozenset[int]]) -> None:
    if keys is None:
        print("absent")
        return
    print(len(keys), bool(keys), 4 in keys, 1 not in keys, sorted(keys))


class Cursor:
    __slots__ = ("picked",)
    picked: Optional[frozenset[int]]

    def __init__(self, picked: Optional[frozenset[int]] = None):
        self.picked = picked


def test(keys: frozenset[int]) -> None:
    print(keys is keys.copy(), keys is frozenset(keys))
    read(keys.copy())


a = Cursor()
read(a.picked)
b = Cursor(frozenset([5, 9, 5]))
read(b.picked)
a.picked = b.picked
b.picked = None
read(a.picked)
read(b.picked)
read(frozenset([4, 3, 4, 2]))
read(None)
read(frozenset({1, 4, -3, 5}))
keys: frozenset[int] = frozenset()
read(keys)
test(frozenset([5, 4]))
