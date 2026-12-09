from __future__ import annotations

import collections.abc as cabc


def visible(names: list[str]) -> cabc.Iterator[tuple[str, Command]]:
    for name in names:
        yield name, name


for key, command in visible(["a", "b"]):
    print(key, command)
