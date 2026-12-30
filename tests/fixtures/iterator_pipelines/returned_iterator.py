from collections.abc import Iterator


def start(items: list[int]) -> Iterator[int]:
    return iter(items)


def nested(items: list[str]) -> Iterator[str]:
    def begin() -> Iterator[str]:
        return iter(items)

    return begin()


numbers = [5, 4, 3]
it = start(numbers)
print(next(it))
numbers.append(66)
print(list(it))
words = nested(["a", "b", "c"])
print(next(words), list(words))
