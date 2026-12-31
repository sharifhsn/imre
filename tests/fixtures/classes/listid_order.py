class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Tile(Shape):
    pass


class Line(Shape):
    pass


def left(item: Tile) -> Tile | None:
    print("first", item.name)
    return item


def right(item: Shape) -> list[Shape]:
    print("second", item.name)
    return [item]


a = Tile("one")
b = Line("one")
c = Tile("one")
print(left(a) in right(a), left(c) not in right(a))
