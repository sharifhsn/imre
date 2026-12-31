class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Row(Shape):
    pass


class Column(Shape):
    pass


def compare(x: Shape,y: Shape) -> None:
    print(x.__class__ is y.__class__, x.__class__ is not y.__class__)


compare(Row("a"), Column("a"))
compare(Row("a"), Row("a"))
