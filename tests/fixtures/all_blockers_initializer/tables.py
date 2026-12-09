from __future__ import annotations


class Pair:
    def __init__(self, left: str, right: str) -> None:
        self.left = left
        self.right = right


FIRST: int = 1

PAIRS: frozenset[Pair] = frozenset({Pair("a", "b")})

SECOND: int = 2
NAMES = ["cp720"]
