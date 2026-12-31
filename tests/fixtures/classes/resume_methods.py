from collections.abc import Iterator


class Reader:
    def __init__(self, value: int) -> None:
        self.value = value

    def pair(self, offset: int) -> Iterator[int]:
        print("start", offset, self.value)
        yield self.value + offset
        self.value += 2
        yield self.value
        print("last")

    def rows(self, offset: int = 0) -> Iterator[int]:
        yield -1
        yield from self.pair(offset)
        yield 11

    def broken(self) -> Iterator[int]:
        yield self.value
        raise ValueError("late error")

    def outer(self) -> Iterator[int]:
        yield 5
        yield from self.broken()
        print("unreachable")


def run() -> None:
    reader = Reader(1)
    saved = reader.rows(offset=8)
    reader.value = 6
    print("created", reader.value)
    print(next(saved))
    print(next(saved))
    reader.value = 20
    for x in saved:
        print(x)
    print("finished", reader.value)
    for x in reader.rows():
        print("partial", x)
        if x > 0:
            break
    print("stopped", reader.value)
    try:
        for x in reader.outer():
            print("item", x)
    except ValueError as err:
        print(err)


run()
