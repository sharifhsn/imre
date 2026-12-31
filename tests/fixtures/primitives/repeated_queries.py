"""Integer queries that can raise must run on the first actual trip."""


def read(words: list[int], slot: int) -> int:
    return words[slot]


def repeated(words: list[int], n: int, slot: int) -> None:
    last = -100
    total = 1 << 90
    try:
        for last in range(n):
            total -= read(words, slot)
    except IndexError as error:
        print(last, total, str(error))
    else:
        print(last, total)


def mismatch(left: str, right: str, mask: list[bool]) -> int:
    limit = min(len(left), len(right))
    for i in range(limit):
        if mask[i] and left[i] != right[i]:
            return i
    return limit


def score(left: str, right: str, mask: list[bool], rounds: int) -> int:
    total = 0
    for _ in range(rounds):
        total += mismatch(left, right, mask)
    return total


def pop(values: list[int]) -> int:
    return values.pop()


def consume(values: list[int], n: int) -> int:
    total = 0
    for _ in range(n):
        total += pop(values)
    return total


for count in [-10, 0, 1, 7, 257]:
    repeated([1 << 91, -17], count, 0)
    repeated([5, 9], count, -1)
    repeated([], count, 1)
    print(score("a🙂c", "aéz", [True, False, True], count))
    print(score("", "a", [], count))

values = [3, 5, 11, 17]
print(consume(values, 3), values)
