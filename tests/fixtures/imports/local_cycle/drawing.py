print("drawing: start")
from shapes import Shape

BRACKETS: tuple[str, str] = ("<", ">")


def draw(shape: Shape) -> str:
    return BRACKETS[0] + shape.name + BRACKETS[1]


print("drawing: end")
