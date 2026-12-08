"""A second isinstance test refines a union-typed local the first test already narrowed."""


class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


class Square(Shape):
    def __init__(self, side: int) -> None:
        super().__init__("square")
        self.side = side


class Tag:
    def __init__(self, text: str) -> None:
        self.text = text


def describe(value: Shape | Tag) -> str:
    if isinstance(value, Shape):
        if isinstance(value, Square):
            return "square " + str(value.side)
        return "shape " + value.name
    return "tag " + value.text


def early(value: Shape | Tag) -> str:
    if not isinstance(value, Shape):
        return "tag " + value.text
    if isinstance(value, Square):
        return "square " + str(value.side * 2)
    return "shape " + value.name


print(describe(Shape("blob")))
print(describe(Square(3)))
print(describe(Tag("t")))
print(early(Shape("blob")))
print(early(Square(3)))
print(early(Tag("t")))
