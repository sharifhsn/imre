"""A borrowed argument stays valid during evaluation and the entire call."""


class Buffer:
    def __init__(self, first: int):
        self.values = [first, -first]
        self.calls = 0


def update(values: list[int], index: int, step: int) -> int:
    values[index] += step
    return values[index]


def swap(owner: Buffer) -> int:
    owner.values = [17, 23]
    return 1


def replace_in_call(values: list[int], owner: Buffer) -> int:
    swap(owner)
    return update(values, 1, 5)


def exercise(owner: Buffer, index: int, value: int) -> None:
    owner.calls += 1
    print(update(owner.values, index, value + 1))
    print(update(owner.values, index, owner.values[index] - 1))
    try:
        print(update(owner.values, index, 1 // (index - index)))
    except ZeroDivisionError:
        print(owner.values)
    try:
        print(update(owner.values, index + 8, value))
    except IndexError:
        print(owner.values)
    # Argument evaluation follows the written order even with keywords.
    print(update(step=value, values=owner.values, index=swap(owner)))
    print(owner.values)
    print(update(index=swap(owner), step=value, values=owner.values))
    print(owner.values)
    print(replace_in_call(owner.values, owner))
    print(owner.values, owner.calls)


def run() -> None:
    for value in (0, 1, -(1 << 96), (1 << 127) - 1):
        exercise(Buffer(value), 0, value)
        exercise(Buffer(value), -1, -value)


run()
