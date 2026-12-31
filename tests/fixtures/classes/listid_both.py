class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Tile(Shape):
    pass


class Line(Shape):
    pass


def includes(needle: Tile | None, rows: list[Shape | None]) -> bool:
    return needle in rows


a = Tile("one")
b = Line("one")
c = Tile("one")
print(includes(a, [a, None, b]), includes(c, [b, a]), includes(None, [a, None]))
print(includes(a, []), includes(a, [b, b, a]), includes(c, [a, b, c]))
