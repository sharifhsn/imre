import collections.abc as cabc


def count() -> int:
    def each() -> cabc.Iterator[int]:
        value = yield 1
        print(value)

    total = 0
    for item in each():
        total += item
    return total


print(count())
