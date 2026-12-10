from __future__ import annotations

import collections.abc as cabc


class Group:
    def __init__(self) -> None:
        self.names = ["a", "b"]

    def visible(self) -> cabc.Iterator[tuple[str, Command]]:
        for name in self.names:
            yield name, name


for key, command in Group().visible():
    print(key, command)
