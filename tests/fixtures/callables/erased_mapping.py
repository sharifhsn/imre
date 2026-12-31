from typing import Any
from collections.abc import MutableMapping


def left() -> Any:
    print("L")
    return 11


def right() -> Any:
    print("R")
    return "text"


class Defaults:
    options: MutableMapping[str, Any] | None

    def __init__(self, options: MutableMapping[str, Any] | None):
        self.options = options

    def available(self, key: str) -> bool:
        return self.options is not None and key in self.options

    def find(self, key: str, invoke: bool = True) -> Any:
        if not self.available(key):
            return None
        assert self.options is not None
        out = self.options[key]
        if invoke and callable(out):
            return out()
        return out


data: MutableMapping[str, Any] = {"a": "v", "b": left, "c": None}
d = Defaults(data)
print(Defaults(None).find("b"), d.find("b"), d.find("a"))
print(callable(d.find("b", False)), d.find("c"))
data["b"] = right
print(d.find("b"), d.find("missing"))


def change(table: MutableMapping[str, Any]) -> bool:
    table["x"] = right
    return True


def current(table: MutableMapping[str, Any]) -> Any:
    original = table["x"]
    if callable(original) and change(table):
        return original()
    return None


items: MutableMapping[str, Any] = {"x": left}
print(current(items))
print(current(items))
