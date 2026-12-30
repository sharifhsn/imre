class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Row(Shape):
    pass


class Column(Shape):
    pass


def choose(n: int) -> Shape:
    print("choose", n)
    if n:
        raise ValueError("no receiver")
    return Column("c")


try:
    print(choose(1).__class__.__module__)
except ValueError as exc:
    print(str(exc))
print(choose(0).__class__.__name__)
