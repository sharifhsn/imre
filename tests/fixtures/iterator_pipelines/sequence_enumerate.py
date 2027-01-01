from collections.abc import Sequence


class Part:
    def __init__(self, ident: int) -> None:
        self.ident = ident


def first(items: Sequence[Part], target: int) -> int:
    try:
        return next(i for i, part in enumerate(items) if part.ident == target)
    except StopIteration:
        return -1


def indices(items: Sequence[int]) -> list[int]:
    return [i for i, item in enumerate(items, start=4) if item > 0]


def run() -> None:
    one = Part(1)
    two = Part(2)
    print(first([one, two, one], 2), first((two, one), 1), first((one,), 9))
    print(indices((4, -1, 3)), indices([5, -6, -1, 0, 3]))


run()
