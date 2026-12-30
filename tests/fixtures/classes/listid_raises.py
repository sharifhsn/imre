class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Tile(Shape):
    pass


class Line(Shape):
    pass


def fail() -> Shape:
    print("first")
    raise ValueError("stop")


def rows() -> list[Shape]:
    print("second")
    return []


try:
    print(fail() in rows())
except ValueError:
    print("done")
