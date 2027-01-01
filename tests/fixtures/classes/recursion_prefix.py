"""The acyclic caller still contributes to the recursion limit."""
import sys


def descend(n: int) -> int:
    if n == 0:
        return 1
    return descend(n - 1) + 1


def outer(n: int) -> int:
    return descend(n)


class Label:
    def __repr__(self) -> str:
        return "label"


limit = sys.getrecursionlimit()
for n in [limit - 4, limit - 3, limit - 2, limit, 8]:
    try:
        print(outer(n))
    except RecursionError:
        print("exhausted")
print(repr([Label()]))
