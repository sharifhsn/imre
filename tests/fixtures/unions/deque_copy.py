import collections.abc as cabc
from collections import deque as Queue


def consume(items: cabc.Sequence[str]) -> None:
    print(len(items))
    items = Queue(items)
    items.append("last")
    print(items.popleft(), list(items))


def reverse_ends(data: cabc.Sequence[int]) -> int:
    data = Queue(data)
    return data.pop() - data.popleft()


source = ["a", "b"]
consume(source)
print(source)
consume(("u", "v", "w"))
consume([])
print(reverse_ends([2, 3, 7]))
print(reverse_ends((4, 1, 0)))
