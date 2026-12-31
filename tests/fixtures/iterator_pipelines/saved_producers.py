from collections.abc import Iterator


def make(values: list[int]) -> Iterator[int]:
    print("start", values)
    for x in values:
        print("pull", x)
        if x == 0:
            raise ValueError("zero")
        if x == -1:
            raise StopIteration("inner")
        yield x + 1


def arguments() -> list[int]:
    print("arguments")
    return [2, 5]


def sample() -> None:
    saved = make(arguments())
    print("allocated")
    alias = saved
    print(alias is saved)
    print(next(alias))
    print(next(saved))
    print(next(alias, 91), next(saved, 92))
    values = [4, 9]
    pending = make(values)
    values.append(0)
    print(next(pending))
    try:
        print(list(pending))
    except ValueError as exc:
        print("caught", str(exc))
    print(next(pending, 93))
    nested = make([-1])
    try:
        print(next(nested))
    except RuntimeError as exc:
        print(str(exc))
    print(next(nested, 94))
    unused = make(arguments())
    print("done")


sample()
saved = make([10, 20])
print("module")
print(next(saved), list(saved))
