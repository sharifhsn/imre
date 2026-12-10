from __future__ import annotations

from functools import cached_property


class Group:
    def __init__(self) -> None:
        self.size = 2

    @cached_property
    def first(self) -> tuple[str, Command]:
        return ("a", "b")


print(Group().first)
