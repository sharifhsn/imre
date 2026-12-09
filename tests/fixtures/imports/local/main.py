"""A function-local import starts its module where the statement first runs, once."""

import eager


def first() -> int:
    print("first: before the import")
    from lazy import data

    print("first: after the import")
    return data.total()


def second() -> int:
    from lazy import data

    return data.TABLE[1]


def member(index: int) -> str:
    if index < 0:
        return "negative"
    from lazy.data import NAMES, TABLE

    return NAMES[index] + str(TABLE[index])


def both() -> str:
    import eager

    return eager.NAME


def branch(flag: bool) -> str:
    if flag:
        from lazy.branchy import LABEL

        return LABEL
    return "skipped"


def loop(count: int) -> int:
    total = 0
    for _ in range(count):
        import lazy.counted

        total += lazy.counted.STEP
    return total


def dotted() -> str:
    import lazy.sub.leaf

    return lazy.sub.leaf.NAME + "/" + lazy.NAME


def alias() -> int:
    import lazy.sub.leaf as leaf
    from lazy.data import total as data_total

    return len(leaf.NAME) + data_total()


def chain() -> str:
    from lazy import outer

    return outer.describe()


def stdlib(value: float, path: str) -> int:
    import math
    import os.path
    from math import sqrt
    from os.path import basename as leaf_name

    return int(math.sqrt(value)) + int(sqrt(value * 4.0)) + len(os.path.dirname(path)) + len(leaf_name(path))


class Reader:
    def read(self, index: int) -> int:
        from lazy.method import SQUARES

        return SQUARES[index]


print("main: start")
print(eager.NAME)
print(member(-1))
print(branch(False))
print(first())
print(second())
print(member(2))
print(both())
print(branch(True))
print(branch(True))
print(loop(3))
print(dotted())
print(alias())
print(chain())
print(chain())
print(stdlib(50.0, "/srv/data/table.txt"))
print(Reader().read(3))
print("main: end")
