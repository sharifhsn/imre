class Position:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value


def compare(a: object, b: object) -> None:
    print(a == b, a != b)


x = Position(1)
compare(x, x)
compare(x, Position(1))
compare(x, 1)
