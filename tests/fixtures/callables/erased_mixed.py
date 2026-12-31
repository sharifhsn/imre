from typing import Any
from collections.abc import MutableMapping


def left() -> Any:
    print("L")
    return 11


def right() -> Any:
    print("R")
    return "text"


def call(fn: Any) -> Any:
    if callable(fn):
        return fn()
    return "fallback"


def one() -> int:
    return 1


def two() -> str:
    return "two"


data: MutableMapping[str, Any] = {"one": one, "left": left, "two": two}
print(call(data["two"]), call(data["one"]), call(data["left"]))
