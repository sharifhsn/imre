"""Only names outside the declared integer layout require a dictionary."""


class Table:
    def __init__(self, values: dict[str, int]):
        self.names = values


class Symbols:
    def __init__(self, table: Table) -> None:
        for name, number in table.names.items():
            setattr(self, name, number)


class Column(Symbols):
    row: int
    data: int
    other: int


class Pair(Symbols):
    left: int
    right: int


def update(c: Column, key: str, value: int) -> None:
    setattr(c, key, value)


def replace(c: Column) -> int:
    update(c, "extra", 71)
    return 90


def run():
    c = Column(Table({"row": 23, "data": 0, "extra": 5}))
    p = Pair(Table({"left": 44, "right": 1 << 90}))
    print(c.row, c.data, p.left, p.right)
    try:
        print(c.other)
    except AttributeError:
        print("missing")
    print(getattr(c, "extra", None))
    print(getattr(c, "extra", replace(c)))
    print(hasattr(c, "extra"))
    update(c, "data", 1 << 113)
    print(c.data)
    update(c, "data", c.data)
    print(getattr(c, "data"))
    update(c, "é", -(1 << 83))
    print(getattr(c, "é", 0))
    delattr(c, "extra")
    print(getattr(c, "extra", -1), hasattr(c, "extra"))
    try:
        delattr(c, "extra")
    except AttributeError:
        print("gone")
    another = Column(Table({"other": 0}))
    print(another.other, getattr(another, "é", None))
    for key in ("__dict__", "__class__"):
        try:
            update(another, key, 1)
        except TypeError:
            print("special", key)
    try:
        update(another, "__weakref__", 1)
    except AttributeError:
        print("weak")


run()
