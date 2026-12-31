class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Tile(Shape):
    pass


class Line(Shape):
    pass


a = Tile("one")
b = Line("one")
c = Tile("one")
def examine(item: Shape, rows: list[Shape]) -> None:
    print(item in rows)
    if item in rows:
        print(rows.index(item))


examine(a, [b, c, a])
examine(c, [a, b])
