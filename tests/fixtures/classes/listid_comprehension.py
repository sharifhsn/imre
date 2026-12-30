class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Tile(Shape):
    pass


class Line(Shape):
    pass


def choose(item: Tile | None, rows: list[Shape]) -> bool:
    matches = [r for r in rows if r.name == "one"]
    return item in matches


a = Tile("one")
b = Line("one")
c = Tile("one")
print(choose(a, [a, b]), choose(c, [b, a]), choose(None, [a]))
print(choose(a, []), choose(a, [b, b, a]), choose(c, [a, b, c]))
