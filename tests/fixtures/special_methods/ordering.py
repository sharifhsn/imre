class Version:
    def __init__(self, major: int, minor: int) -> None:
        self.major = major
        self.minor = minor

    def _key(self) -> tuple[int, int]:
        return (self.major, self.minor)

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, Version):
            return NotImplemented
        return self._key() == other._key()

    def __lt__(self, other: "Version") -> bool:
        if not isinstance(other, Version):
            return NotImplemented
        return self._key() < other._key()

    def __le__(self, other: "Version") -> bool:
        if not isinstance(other, Version):
            return NotImplemented
        return self._key() <= other._key()

    def __gt__(self, other: "Version") -> bool:
        if not isinstance(other, Version):
            return NotImplemented
        return self._key() > other._key()

    def __ge__(self, other: "Version") -> bool:
        if not isinstance(other, Version):
            return NotImplemented
        return self._key() >= other._key()


class Meters:
    def __init__(self, value: int) -> None:
        self.value = value

    def __lt__(self, other: object) -> bool:
        print("Meters.__lt__")
        if isinstance(other, Meters):
            return self.value < other.value
        if isinstance(other, int):
            return self.value < other
        return NotImplemented

    def __gt__(self, other: object) -> bool:
        print("Meters.__gt__")
        if isinstance(other, Meters):
            return self.value > other.value
        if isinstance(other, int):
            return self.value > other
        return NotImplemented


def main() -> None:
    a = Version(1, 2)
    b = Version(1, 10)
    print(a < b, a <= b, a > b, a >= b, a == b, a != b)
    print(b < a, b <= a, b > a, b >= a)
    print(a <= a, a >= a, a < a)
    print(a < b < Version(2, 0), b < a < Version(2, 0))
    m = Meters(3)
    # The reflected method of the right operand answers for an int on the left.
    print(m < 5, m > 5, 5 < m, 5 > m)
    print(m < Meters(4), Meters(4) > m)
    try:
        print(a < 1)
    except TypeError as error:
        print("TypeError:", error)
    try:
        print(m < "x")
    except TypeError as error:
        print("TypeError:", error)


main()
