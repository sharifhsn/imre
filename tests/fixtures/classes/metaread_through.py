class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Row(Shape):
    pass


class Column(Shape):
    pass


def what(z: Shape) -> type:
    return z.__class__


print(what(Column("c")).__name__)
