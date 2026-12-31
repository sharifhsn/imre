from collections.abc import Mapping
from enum import Enum
from typing import Any


class Marker(Enum):
    MISSING = object()


UNSET = Marker.MISSING


def read(data: Mapping[str, Any], key: str) -> None:
    value = data.get(key, UNSET)
    print(value is UNSET, data.get(key) is None)


def optional(data: Mapping[str, int], key: str | None) -> None:
    print(data.get(key, -1))


def payload(data: Mapping[str, bytes] | None = None) -> None:
    if data is None:
        print("absent")
        return
    print(data.get("x", b"fallback"))


read({"a": 1}, "a")
read({"a": 1}, "b")
read({"a": None}, "a")
read({"a": UNSET}, "a")
optional({"a": 1}, "a")
optional({"a": 1}, None)
payload()
payload({})
payload({"x": b"known"})


class Root:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value


class Child(Root):
    def __init__(self, value: int) -> None:
        super().__init__(value)


def show(data: Mapping[str, Root]) -> None:
    print(data["a"].value)


def relay(data: Mapping[str, Child]) -> None:
    show(data)


entries: dict[str, Child] = {"a": Child(42)}
show(entries)
relay(entries)
