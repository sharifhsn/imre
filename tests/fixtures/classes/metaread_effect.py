class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Row(Shape):
    pass


class Column(Shape):
    pass


def choose(n: int) -> Shape:
    print("choose", n)
    if n == 1:
        return Row("r")
    return Column("c")


print(choose(1).__class__.__name__, choose(2).__class__.__qualname__)
print(choose(0).__class__.__module__)
