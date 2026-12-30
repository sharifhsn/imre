from typing import Any


class Node:
    key: int

    def __init__(self, n: int):
        self.key = n

    def __eq__(self, other: Any) -> bool:
        return isinstance(other, Node) and self.key == other.key

    __hash__: Any = None


def make() -> Node:
    print("made")
    raise ValueError("first")


try:
    print(hash(make()))
except Exception as exc:
    print(type(exc).__name__, str(exc))
