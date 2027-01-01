"""Use descriptor and owner tags without inspecting a mutable list's contents."""

from __future__ import annotations

from typing import Union

Entry = Union["Folder", "Page"]


class Page:
    __slots__ = ("text",)
    text: str

    def __init__(self, text: str) -> None:
        self.text = text


class Folder:
    __slots__ = ("items",)
    items: list[Entry]

    def __init__(self) -> None:
        self.items = []


def group(items: Entry | list[Entry]) -> list[Entry]:
    if isinstance(items, list):
        return items
    return [items]


def describe(value: list[Entry] | Page | Folder) -> str:
    if isinstance(value, Page):
        return value.text
    if isinstance(value, Folder):
        return "folder" + str(len(value.items))
    return "pages" + str(len(value))


def run() -> None:
    doc = Folder()
    first = Page("intro")
    print(describe(first), describe(doc), describe(doc.items))
    shared = group(doc.items)
    print(shared is doc.items)
    shared.append(first)
    inner = Folder()
    doc.items.append(inner)
    inner.items.append(doc)
    print(describe(shared), describe(shared[1]))
    for item in doc.items:
        children = group(item)
        print(describe(children[0]), children[0] is item)
    first.text = "changed"
    print(describe(shared[0]))


run()
