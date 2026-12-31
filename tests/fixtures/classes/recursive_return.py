"""Missing edges, equal keys on distinct nodes and recursive updates."""
from __future__ import annotations


class Node:
    def __init__(self, key: int) -> None:
        self.key = key

    def reset(self) -> None:
        self.edge = self

    def attach(self, other: Node) -> None:
        self.edge = other

    def resolve(self, update: bool = False) -> Node:
        next_node = self.edge
        if next_node.key != self.key:
            next_node = next_node.resolve(update)
            if update:
                self.edge = next_node
        return next_node


def exhaust(node: Node) -> str:
    try:
        return exhaust(node)
    except RecursionError:
        try:
            node.resolve()
        except RecursionError:
            return "limit"
        return "unexpected success"


def run(n: int) -> None:
    start = Node(0)
    mid = Node(1)
    end = Node(n)
    try:
        print(start.resolve().key)
    except AttributeError:
        print("missing")
    start.reset()
    start.attach(mid)
    mid.attach(end)
    end.attach(end)
    print(start.resolve() is end, start.edge is mid)
    print(start.resolve(True) is end, start.edge is end)
    print(exhaust(end))
    twin = Node(n)
    end.attach(twin)
    print(end.resolve() is twin, start.resolve() is twin)
    print(start.edge.key, mid.edge.key)


run(3)
run(1 << 98)
