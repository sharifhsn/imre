from dataclasses import dataclass
from enum import StrEnum


class Mode(StrEnum):
    A = "one"
    B = "two"


@dataclass(frozen=True)
class Rank:
    n: int

    def __lt__(self, other) -> bool:
        if self.n < 0 or other.n < 0:
            raise ValueError("invalid rank")
        return self.n // 2 < other.n // 2


def exercise() -> None:
    def key(item: int) -> tuple:
        print("key", item)
        return (0, (Rank(item), -item))

    # Unequal ranks can be unordered. The last field must not break that tie.
    items = [4, 5, 0, 3, 1, 2, 0]
    print(sorted(items, key=key))
    items.sort(key=key, reverse=True)
    print(items)
    failed = [0, -1]
    try:
        failed.sort(key=key)
    except ValueError as error:
        print(str(error), failed)
    ranks = [Rank(3), Rank(2), Rank(1)]
    ranks.sort()
    print([rank.n for rank in ranks])


exercise()


def index_search() -> None:
    choices = [Mode.B, Mode.A, Mode.B]
    print(choices.index(Mode.B), choices.index(Mode.A))
    vals = [0, 1, 1]
    print(vals.index(vals.pop()))
    try:
        print(vals.index(2))
    except ValueError as err:
        print(str(err))


index_search()
