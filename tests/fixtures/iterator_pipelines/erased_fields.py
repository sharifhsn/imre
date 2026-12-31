from typing import Any
from dataclasses import dataclass
from enum import Enum, StrEnum
from pathlib import Path


@dataclass(slots=True)
class Point:
    x: int
    y: int


class Plain(Enum):
    NAME = "word"


class Label(StrEnum):
    NAME = "ab猫"


def scan(value: Any) -> None:
    try:
        it = iter(value)
        print("ready")
    except TypeError as exc:
        print(str(exc))
        return
    for item in it:
        print(repr(item))


scan(Point(8, 9))
scan(Plain.NAME)
scan(Label.NAME)
scan(Path("tmp"))
scan(object())
scan(ValueError("bad"))
