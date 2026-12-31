from collections.abc import Mapping
from typing import Any


class Entry:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value


def lookup(data: Mapping[str, Entry], key: str, fallback: Entry) -> Entry:
    found = data.get(key)
    if found is not None:
        print(found.value)
        found.value += 1
    return data.get(key, fallback)


def inspect(data: Mapping[str, Entry] = {}) -> None:
    print(len(data), bool(data), "x" in data, "y" not in data)
    try:
        print(data["x"].value)
    except KeyError as missing:
        print("missing", str(missing))


def view(data: dict[str, int]) -> Mapping[str, int]:
    print("receiver")
    return data


def key() -> str:
    print("key")
    return "x"


def change(data: dict[str, int]) -> int:
    print("default")
    data["x"] = 42
    return -1


def stop() -> int:
    print("raising")
    raise ValueError("stop")


def numeric(data: Mapping[str, int]) -> None:
    print(data["x"], data.get("x", -1), data.get("missing", -2))
    print(data.get("missing") is None, data.get("x", None) is None)
    try:
        print(data.get("x", stop()))
    except ValueError as err:
        print(str(err))


def boxed(data: Mapping[str, Any], key: str) -> None:
    print(data.get(key, "absent"))


def forward(data: Mapping[str, int]) -> None:
    boxed(data, "x")
    boxed(data, "y")


entry = Entry(100)
fallback = Entry(-1)
records = {"x": entry}
inspect()
inspect(records)
print(lookup(records, "x", fallback) is entry)
print(lookup(records, "y", fallback) is fallback)
print(entry.value, fallback.value)
inspect({"x": Entry(88)})
values: dict[str, int] = {"x": 1}
print(view(values).get(key(), change(values)))
numeric(values)
forward(values)
boxed({"x": "value"}, "x")
