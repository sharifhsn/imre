from collections.abc import Iterator


def descend(n: int, path: list[int]) -> Iterator[int]:
    path.append(n)
    yield len(path)
    if n:
        yield from descend(n - 1, path)
    yield path.pop()


def left(n: int) -> Iterator[int]:
    yield n
    if n > 0:
        yield from right(n - 1)
    yield -n


def right(n: int) -> Iterator[int]:
    yield from left(n)
    yield n + 10


def fail(n: int) -> Iterator[int]:
    if n > 0:
        yield from fail(n - 1)
    yield n
    raise ValueError("end")


def run() -> None:
    path: list[int] = []
    for x in descend(3, path):
        print(x, path)
    print(path)
    for x in right(2):
        print(x)
    for x in descend(9, path):
        if x == 3:
            break
    print(path)
    try:
        for x in fail(2):
            print(x)
    except ValueError as exc:
        print(str(exc))


run()
