from collections.abc import Generator, Iterator


def counted(limit: int) -> Iterator[int]:
    yield -1
    for index in range(limit):
        yield index * 2
    index = limit
    while index > 0:
        index -= 1
        if index % 2:
            continue
        yield 100 + index
    yield 99


def words(count: int) -> Iterator[str]:
    for index in range(count):
        yield "w" + str(index)


def chunks(data: bytes, size: int) -> Generator[bytes, None, None]:
    position = 0
    while position < len(data):
        yield data[position : position + size]
        position += size


def pairs(names: list[str]) -> Generator[tuple[str, int]]:
    for index, name in enumerate(names):
        yield name, index


def make(limit: int) -> Iterator[int]:
    return counted(limit + 1)


def total(items: Iterator[int]) -> int:
    result = 0
    for item in items:
        result += item
    return result


def first_two(items: Iterator[str]) -> tuple[str, str]:
    return next(items), next(items)


def nothing() -> Iterator[int]:
    return
    yield 1


def optional_items(flag: bool) -> Iterator[int | None]:
    yield 1
    if flag:
        yield None
    yield 3


def signals() -> Iterator[None]:
    print("first signal")
    yield
    print("second signal")
    yield None


class Holder:
    def __init__(self, limit: int) -> None:
        self.items: Iterator[int] = counted(limit)
        self.taken: int = 0

    def take(self) -> int:
        self.taken += 1
        return next(self.items)


def main() -> None:
    for value in counted(3):
        print(value)
    saved = counted(2)
    print(next(saved), next(saved))
    for value in saved:
        print("rest", value)
    print(next(saved, -7))
    alias = saved
    print(alias is saved, next(alias, -8))

    print(list(make(1)))
    print(total(counted(4)), total(make(0)))
    print(first_two(words(3)))
    print(",".join(words(4)), "".join(words(0)) == "")
    print(list(chunks(b"abcdefgh", 3)))
    print(dict(pairs(["a", "b"])))
    print(sorted(counted(2), reverse=True))
    print(sum(counted(3)), max(counted(3)), min(counted(3)))
    print(any(value > 50 for value in counted(1)), all(value for value in counted(0)))
    print([value + 1 for value in counted(1)], sorted({value for value in counted(1)}))
    unique = set(counted(2))
    print(sorted(unique), len(unique))
    frozen = tuple(words(2))
    print(frozen)
    print(len(frozen))
    for index, word in enumerate(words(2)):
        print(index, word)
    for number, word in zip(counted(5), words(2)):
        print(number, word)
    print(list(nothing()))
    print(list(optional_items(True)))
    print(list(optional_items(False)))
    print(list(signals()))

    stored = [counted(0), counted(1)]
    for generator in stored:
        print(list(generator))
    table = {"a": words(1), "b": words(2)}
    print(list(table["b"]), next(table["a"]))
    pair = (words(1), 5)
    print(list(pair[0]), pair[1])

    holder = Holder(1)
    print(holder.take(), holder.take(), holder.taken)

    exhausted = counted(0)
    print(list(exhausted), list(exhausted))
    try:
        next(exhausted)
    except StopIteration:
        print("stopped")
    lazy = words(1000000)
    print(next(lazy), next(lazy))
    # Suspended frames do not count toward the recursion depth of their consumer.
    suspended = [counted(0) for _ in range(1500)]
    print(sum(next(generator) for generator in suspended), len(suspended))


main()
module_level = counted(1)
print(next(module_level))
print(list(module_level))
