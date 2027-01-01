"""Only the affected literal positions of immutable record fields can widen."""
from __future__ import annotations

from typing import Any, Literal, cast


class Pair:
    data: tuple[Literal["on", "off"], Literal[1, 2]] | None

    def __init__(self) -> None:
        self.data = None

    def label(self, value: tuple[str, Literal[1, 2]] | None) -> None:
        self.data = cast("Any", value)

    def count(self, value: tuple[Literal["on", "off"], int]) -> None:
        self.data = cast("Any", value)

    def read(self) -> tuple[str, int] | None:
        return self.data


def run(item: Pair, label: tuple[str, Literal[1, 2]]) -> None:
    state = item.read()
    if state is None:
        print("empty")
    else:
        print(state)
    item.label(label)
    state = item.read()
    if state is not None:
        print(state, state[0] == label[0] and state[1] == label[1])
    item.count(("off", 37))
    state = item.read()
    if state is None:
        print("empty")
    else:
        print(state)
    item.label(None)
    print(item.data is None)


run(Pair(), ("new", 2))
