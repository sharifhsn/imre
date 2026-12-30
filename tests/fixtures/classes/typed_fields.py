from __future__ import annotations

from typing import TypedDict


class Detail(TypedDict, total=False):
    labels: tuple[str, ...]
    mode: str
    enabled: str


def build(mode: str, enabled: bool) -> Detail:
    data: Detail = {}
    data["mode"] = mode
    if enabled:
        data["labels"] = ("x", "y")
        data["enabled"] = "yes"
    return data


def show(data: Detail) -> None:
    if "labels" in data:
        print(", ".join(data["labels"]))
    print(data["mode"].upper())
    try:
        print(data["enabled"])
    except KeyError as missing:
        print("missing", str(missing))


show(build("a", True))
show(build("b", False))


class Note(TypedDict):
    name: str
    number: int


def make_note(n: int) -> Note:
    return {"number": n, "name": "alias"}


def change(n: Note) -> None:
    n["number"] = n["number"] + 2


item = make_note(40)
alias = item
change(item)
print(alias["number"], alias["name"].upper(), "number" in alias)
