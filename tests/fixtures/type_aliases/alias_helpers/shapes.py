import typing
from enum import Enum


class Unit(Enum):
    PIXEL = "px"
    POINT = "pt"


class Box:
    def __init__(self, width: int, height: int) -> None:
        self.width = width
        self.height = height


Text = typing.Union[str, bytes]
MaybeBox = typing.Optional[Box]
Boxes = typing.List[Box]
MaybeUnit = typing.Optional[Unit]
Sizes = typing.Dict[str, "MaybeBox"]
Measure = typing.Callable[[Box], int]


def area(box: MaybeBox) -> int:
    return 0 if box is None else box.width * box.height
