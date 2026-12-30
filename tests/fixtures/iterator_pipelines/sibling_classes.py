from dataclasses import dataclass
from typing import Any


@dataclass(slots=True)
class Account:
    name: str


@dataclass(slots=True)
class Record:
    name: str


def same(x: Any, y: Any) -> None:
    print(type(x) is type(y), type(x) is int, type(y) is str)


same(Account("a"), Account("b"))
same(Account("a"), Record("b"))
same(1, 2)
same(1, True)
same(False, "a")
