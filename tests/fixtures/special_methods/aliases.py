from typing import Optional


class Amount:
    def __init__(self, value: int) -> None:
        self.value = value

    def __add__(self, other: object) -> "Amount":
        if isinstance(other, Amount):
            return Amount(self.value + other.value)
        if isinstance(other, int):
            return Amount(self.value + other)
        return NotImplemented

    __radd__ = __add__

    def __mul__(self, other: int) -> "Amount":
        return Amount(self.value * other)

    __rmul__ = __mul__

    def __eq__(self, other: object) -> bool:
        if other is None:
            return False
        if type(other) is type(self):
            return self.value == other.value
        if isinstance(other, int):
            return self.value == other
        return NotImplemented

    def __lt__(self, other: "Amount") -> bool:
        return self.value < other.value

    def __le__(self, other: "Amount") -> bool:
        return self.__lt__(other) or self.__eq__(other)

    __hash__ = None


def find(values: list[Amount], wanted: int) -> Optional[Amount]:
    for value in values:
        if value == wanted:
            return value
    return None


def main() -> None:
    a = Amount(2)
    b = Amount(5)
    print((a + b).value, (a + 1).value, (1 + a).value)
    print((a * 3).value, (3 * a).value)
    print(a == b, a == Amount(2), a == 2, 2 == a, a != 2, a == None)
    print(a < b, a <= b, b <= a, a <= Amount(2))
    # Every operand of a chain goes through the same methods.
    print(a < b < Amount(9), a < b < Amount(3), a <= a <= b)
    found = find([a, b], 5)
    missing = find([a, b], 7)
    print(found == b, found == a, missing == a, a == missing, missing == None)
    total = 0
    for item in [a, b]:
        total = total + item.value
    print(total)


main()
