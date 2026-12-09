from __future__ import annotations

import collections.abc as cabc


def count() -> int:
    def each() -> cabc.Iterator[tuple[str, Command]]:
        yield "a", "a"

    total = 0
    for item in each():
        total += 1
    return total


print(count())
