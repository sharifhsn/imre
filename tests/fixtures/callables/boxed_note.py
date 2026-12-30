from dataclasses import dataclass
from typing import Any, Union


@dataclass(frozen=True, slots=True)
class Note:
    n: int


def display(x: Note | Any | None = None) -> int:
    if isinstance(x, Note):
        return x.n
    if x is None:
        return -1
    return 0


def forward(x: Union[Any, Note, None]) -> int:
    return display(x)


print(display(), forward(None), forward(Note(5)), display("ok"))
