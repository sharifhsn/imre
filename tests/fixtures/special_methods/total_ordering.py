from functools import total_ordering


@total_ordering
class Card:
    def __init__(self, rank: int) -> None:
        self.rank = rank

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, Card):
            return NotImplemented
        return self.rank == other.rank

    def __lt__(self, other: object) -> bool:
        if not isinstance(other, Card):
            return NotImplemented
        return self.rank < other.rank


@total_ordering
class Weight:
    def __init__(self, grams: int) -> None:
        self.grams = grams

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, Weight):
            return NotImplemented
        return self.grams == other.grams

    def __ge__(self, other: object) -> bool:
        if not isinstance(other, Weight):
            return NotImplemented
        return self.grams >= other.grams


def main() -> None:
    low = Card(2)
    high = Card(11)
    same = Card(2)
    print(low < high, low <= high, low > high, low >= high)
    print(low < same, low <= same, low > same, low >= same)
    print(high < low, high <= low, high > low, high >= low)
    a = Weight(5)
    b = Weight(7)
    print(a < b, a <= b, a > b, a >= b)
    print(a < a, a <= a, a > a, a >= a)
    try:
        print(low <= 3)
    except TypeError as error:
        print("TypeError:", error)


main()
