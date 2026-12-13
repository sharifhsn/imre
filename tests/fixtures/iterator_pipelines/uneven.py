from itertools import batched, zip_longest


def fill() -> int:
    print("fill")
    return -1


def source(n: int) -> list[int]:
    print("source", n)
    return list(range(n))


def longest() -> None:
    print(list(zip_longest()))
    print(sum(x for (x,) in zip_longest(range(4))))
    print(list(zip_longest([1, 2], ["abc"])))
    print(list(zip_longest((), [1, 2])))
    print(list(zip_longest(source(2), source(3), fillvalue=fill())))
    print(sum(x * y for x, y in zip_longest(range(2), range(5), fillvalue=3)))
    for row in zip_longest([1, 2], [3, 4]):
        print(row)


def batches() -> None:
    print(list(batched(range(5), 2)))
    print(list(batched(iterable="aö𝄞", n=2)))
    print(list(batched([2, 3], 2, strict=True)))
    for size in [0, -1, 1 << 100, 2]:
        try:
            for batch in batched("abc", size, strict=True):
                print(batch)
        except ValueError as err:
            print(err)
        except OverflowError as err:
            print(err)
    chunks = batched(range(7), 3)
    print(next(chunks))
    print(list(chunks))


def mutation() -> None:
    short = [1]
    for a, b in zip_longest(short, range(4), fillvalue=-1):
        print(a, b)
        if b == 1:
            short.append(2)

    cursor = iter(range(1, 6))
    groups = batched(cursor, 2)
    print(next(cursor))
    print(next(groups))
    print(list(cursor))
    print(list(groups))


longest()
batches()
mutation()
