class Flag:
    def __init__(self, n: int) -> None:
        self.n = n

    def __hash__(self) -> int:
        return self.n

    def __eq__(self, other: object) -> bool:
        if self.__class__ is not other.__class__:
            return NotImplemented
        return self.n == other.n


class Icon(Flag):
    pass


def compare(a: Flag, b: Flag) -> None:
    print(a == b, a != b, b == a, b != a)


compare(Flag(3), Flag(3))
compare(Flag(3), Icon(3))
compare(Icon(5), Flag(3))
compare(Icon(5), Icon(5))
