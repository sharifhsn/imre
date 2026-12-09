"""Shapes with two refused functions and a refused class member."""


class Square:
    def __init__(self, side: int) -> None:
        self.side = side

    def area(self) -> int:
        return self.side * self.side

    def grow(self, *amounts: int) -> None:
        super().__init__(*amounts)


def area_of(square: Square) -> int:
    return square.area()


def describe(square: Square) -> str:
    try:
        text = str(square.side)
    except* ValueError:
        text = "?"
    return "side " + text


def scale(square: Square, factor: int) -> Square:
    global last_factor
    last_factor = factor
    return Square(square.side * factor)
