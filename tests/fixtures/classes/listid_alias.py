class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Tile(Shape):
    pass


class Line(Shape):
    pass


class Holder:
    def __init__(self, current: Shape) -> None:
        self.current = current

    def change(self) -> list[Shape]:
        saved = self.current
        self.current = Shape("new")
        return [saved]


obj = Holder(Shape("old"))
print(obj.current in obj.change(), obj.current.name)
