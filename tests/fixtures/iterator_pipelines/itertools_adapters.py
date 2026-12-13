import itertools as it
from itertools import pairwise


def pull(n: int) -> int:
    print("pull", n)
    return n


def select(n: int) -> bool:
    print("test", n)
    return n < 3


def difference(a: int, b: int) -> int:
    return b - a


def add(a: int, b: int) -> int:
    if a == 2:
        raise StopIteration
    if b == 0:
        raise ValueError("zero")
    return a + b


def groups() -> None:
    for key, group in it.groupby([0, 0, 1, 1], key=pull):
        print(pull(-key), list(group))
    for letter, run in it.groupby("abbbc"):
        print(letter, len(list(run)))


print(len(list(pairwise(""))), len(list(pairwise("x"))))
for a, b in pairwise("αβγ"):
    print(a, b)
print(sum(it.starmap(difference, pairwise([1, 3, 6, 10]))))
print(list(it.starmap(lambda x, y: x * y, [(2, 3), (1, 4)])))
print(list(it.starmap(add, [(1, 3), (2, 4), (1, 0)])))
try:
    print(list(it.starmap(add, [(1, 0)])))
except ValueError as exc:
    print(exc)

for left, right in pairwise(pull(n) for n in range(8)):
    if right == 2:
        break
    print(left, right)
print(list(it.compress((pull(n) for n in range(5)), (pull(i) for i in [-1, 0]))))
print(list(it.compress([42], (pull(i) for i in range(3)))))
print(list(it.filterfalse(None, ["", "x", "", "y"])))
print(list(it.takewhile(bool, [1, 2, 0, 3])))
print(list(it.dropwhile(bool, [1, 2, 0, 3])))
print(list(it.filterfalse(select, [1, 2, 3, 4, 1])))
print(list(it.dropwhile(select, [1, 2, 3, 4, 1])))
print(list(it.takewhile(select, (pull(n) for n in [1, 2, 3, 4, 1]))))
groups()
