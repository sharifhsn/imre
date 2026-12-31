class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Tile(Shape):
    pass


class Line(Shape):
    pass


def before(items: list[Shape]) -> Shape:
    print("first")
    return items[0]


def after(items: list[Shape]) -> list[Shape]:
    print("second")
    items.clear()
    return items


def test(items: list[Shape]) -> bool:
    return before(items) in after(items)


a = Tile("one")
b = Line("one")
c = Tile("one")
print(test([a, b, c]))
