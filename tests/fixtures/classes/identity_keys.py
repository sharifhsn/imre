from __future__ import annotations


class State:
    edges: list[tuple[str | None, "State"]]
    serial: int

    def __init__(self, serial: int) -> None:
        self.edges = []
        self.serial = serial

    def link(self, other: State) -> None:
        self.edges.append((None, other))


def table(n: int) -> dict[State, int]:
    result: dict[State, int] = {}
    for i in range(n):
        key = State(i)
        result[key] = i
        key.link(key)
        key.serial += 1
    return result


def check() -> None:
    first = State(4)
    other = State(4)
    alias = first
    owned = {first: 1, other: 2}
    visible: set[State] = {alias, first, other}
    print(len(owned), len(visible), other in owned, State(4) in visible)
    first.link(other)
    first.serial += 1
    print(owned[alias], owned[other], first in visible)
    owned[alias] = 6
    visible.discard(first)
    print(owned[first], other in visible, first in visible)
    keys = table(1500)
    total = 0
    for key in keys:
        total += keys[key]
        assert key.edges[0][1] is key
    print(total, len(keys))


check()
