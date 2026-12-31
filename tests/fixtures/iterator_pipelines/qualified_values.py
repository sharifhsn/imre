from pathlib import Path, PurePosixPath
from io import BytesIO, StringIO
from dataclasses import dataclass
from typing import Any


def show(value: Any) -> None:
    cls = type(value)
    print(cls, cls.__name__, cls.__qualname__, cls.__module__)


@dataclass(slots=True)
class Coord:
    x: int
    y: int


show(Coord(5, 7))
show(Path("abc"))
show(PurePosixPath("/tmp"))
show(BytesIO())
show(StringIO())
show(object())
show(ValueError("bad"))
