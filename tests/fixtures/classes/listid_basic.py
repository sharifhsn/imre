class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Tile(Shape):
    pass


class Line(Shape):
    pass


def includes(needle: Tile | None, rows: list[Shape]) -> bool:
    return needle in rows


a = Tile("one")
b = Line("one")
c = Tile("one")
print(includes(a, [a, b]), includes(c, [b, a]), includes(None, [a]))
print(includes(a, []), includes(a, [b, b, a]), includes(c, [a, b, c]))
