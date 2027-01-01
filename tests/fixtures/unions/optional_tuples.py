"""Compare nullable prefix-compatible tuples after evaluating both operands."""


class Cell:
    def __init__(self, key: tuple[int, int] | tuple[int, int, str] | None):
        self.key = key

    def clear(self) -> tuple[int, int] | tuple[int, int, str] | None:
        print("clear")
        self.key = None
        return (2, 3)


def pair(a: Cell, b: Cell) -> None:
    print(a.key == b.key, a.key != b.key)
    try:
        print(a.key < b.key, a.key >= b.key, a.key <= b.key, a.key > b.key)
    except TypeError as error:
        print(str(error))


def alias(a: Cell, b: Cell) -> None:
    print(a.key == b.clear())
    print(a.key == b.key)
    try:
        print(a.key < b.clear())
    except TypeError as error:
        print(str(error))


def exact(a: tuple[int, ...], b: tuple[int, ...] | None) -> None:
    print(a == b, b != a)
    try:
        print(a > b)
    except TypeError as error:
        print(str(error))


x = Cell((2, 3))
y = Cell((2, 3, "q"))
z = Cell(None)
pair(x, y)
pair(y, x)
pair(y, y)
pair(y, z)
pair(z, y)
pair(z, z)
alias(x, x)
exact((1, 2), (1,))
exact((3,), None)
