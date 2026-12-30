class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Row(Shape):
    pass


class Column(Shape):
    pass


def label(x: Shape | None) -> str:
    if x is None:
        return "none"
    return x.__class__.__name__


print(label(None), label(Row("κ")))
