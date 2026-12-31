from __future__ import annotations

TYPE_CHECKING = False
if TYPE_CHECKING:
    from typing import Literal


def display(value: str | Literal[False] | None = None) -> str:
    if isinstance(value, str):
        return value
    if value is False:
        return "skip"
    return "default"


def choose(flag: Literal[True], skip: Literal[False] = False) -> bool:
    return flag and not skip


def nullable(flag: Literal[False] | None) -> bool:
    if flag is None:
        return True
    return flag


print(display(), display(False), display("user"))
print(choose(True), choose(True, False), nullable(False), nullable(None))
