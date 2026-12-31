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


def status(value: Literal[False] | None) -> bool:
    return False is value


def guard(value: str | Literal[False] | None) -> bool:
    return value is not False


def observe(value: bool | None, order: list[int]) -> bool | None:
    order.append(1)
    return value


def mark(order: list[int]) -> bool:
    order.append(2)
    return False


print(display(), display(False), display("user"))
print(choose(True), choose(True, False), nullable(False), nullable(None))
print(status(None), status(False), guard(None), guard(False), guard("hello"))
order: list[int] = []
print(observe(None, order) is mark(order))
print(mark(order) is observe(False, order), order)
