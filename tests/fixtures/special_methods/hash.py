class Key:
    def __init__(self, family: str, major: int, minor: int) -> None:
        self.family = family
        self.major = major
        self.minor = minor

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, Key):
            return NotImplemented
        return (self.family, self.major, self.minor) == (other.family, other.major, other.minor)

    def __hash__(self) -> int:
        return hash((self.family, self.major, self.minor))


class Fixed:
    def __init__(self, value: int) -> None:
        self.value = value

    def __eq__(self, other: object) -> bool:
        return isinstance(other, Fixed) and self.value == other.value

    def __hash__(self) -> int:
        return self.value


class Negative:
    def __hash__(self) -> int:
        return -1


def main() -> None:
    a = Key("cp", 3, 13)
    b = Key("cp", 3, 13)
    c = Key("pp", 3, 10)
    print(a == b, hash(a) == hash(b), a is b)
    print(a == c, a != c)
    print(hash(Fixed(41)), hash(Fixed(41)) == hash(Fixed(41)), Fixed(1) == Fixed(1), Fixed(1) == Fixed(2))
    # hash() never returns -1.
    print(hash(Negative()))
    print(hash((1, "x")) == hash((1, "x")), hash((1, 2)) == hash((2, 1)))


main()
