import weakref
from typing import Any, Callable


class Tag:
    name: str
    meta: dict[str, list[str]]

    def __init__(self, name: str):
        self.name = name
        self.meta = {"tags": [name, "nested"]}


def collect(handler: Callable[..., Any]):
    try:
        labels = handler.labels
    except AttributeError as exc:
        print("missing", exc)
    else:
        del handler.labels
        print("removed", hasattr(handler, "labels"))
        for label in reversed(labels):
            print(label.name, label.meta["tags"][1])


def mark(action: Callable[..., Any], tag: Tag) -> None:
    if not hasattr(action, "labels"):
        action.labels = []
    action.labels.append(tag)


def title(value: str) -> str:
    return "[" + value + "]"


class Watch:
    def __init__(self, tag: Tag):
        self.item: Tag = weakref.proxy(tag)


def enroll(handler: Callable[..., Any]) -> Watch:
    tag = Tag("entry")
    observer = Watch(tag)
    mark(handler, tag)
    return observer


def use(handler: Callable[..., Any], watch: Watch) -> None:
    print(watch.item.name)
    alias = handler.labels
    collect(handler)
    print(watch.item.name, alias[0].name)


def exercise(handler: Callable[..., Any]) -> None:
    watch = enroll(handler)
    use(handler, watch)
    try:
        print(watch.item.name)
    except ReferenceError:
        print("released")


exercise(title)
