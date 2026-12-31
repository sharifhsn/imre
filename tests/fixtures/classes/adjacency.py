from __future__ import annotations


class State:
    arcs: list[tuple[str | None, "State"]]
    index: int

    def __init__(self, index: int) -> None:
        self.arcs = []
        self.index = index

    def add(self, target: State, label: str | None = None) -> None:
        self.arcs.append((label, target))


class Table:
    edges: dict[str, "Table"]

    def __init__(self) -> None:
        self.edges = {}


def graph(number: int) -> tuple[str | None, State]:
    source = State(number)
    target = State(number + 1)
    source.add(target, "edge")
    source.arcs.append(source.arcs[0])
    target.add(source)
    target.add(target, "loop")
    return source.arcs[0]


def check() -> None:
    saved = graph(7)
    first = Table()
    first.edges["loop"] = first
    alias = first.edges
    for i in range(1100):
        discarded = graph(i)
        first = Table()
        first.edges["loop"] = first
    target = saved[1]
    source = target.arcs[0][1]
    print(source.index, saved[0], target.index, target.arcs[0][0])
    print(source.arcs[0] is source.arcs[1], target.arcs[1][1] is target)
    separate = (saved[0], target)
    print(saved is source.arcs[1], saved is separate, separate[1] is target)
    print(alias["loop"].edges is alias, discarded[1].index)


check()
