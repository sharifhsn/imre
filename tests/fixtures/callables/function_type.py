from typing import Any, Callable


class Tag:
    name: str
    meta: type

    def __init__(self, name: str):
        self.name = name
        self.meta = bool


def collect(handler: Callable[..., Any]) -> None:
    try:
        labels = handler.labels
    except AttributeError as exc:
        print("missing", exc)
    else:
        del handler.labels
        print("removed", hasattr(handler, "labels"))
        for label in reversed(labels):
            print(label.name, label.meta is bool)


def mark(action: Callable[..., Any], tag: Tag) -> None:
    if not hasattr(action, "labels"):
        action.labels = []
    action.labels.append(tag)


def first(value: str) -> str:
    return value.upper()


def second(value: str) -> str:
    return "[" + value + "]"


collect(first)
mark(first, Tag("one"))
mark(second, Tag("other"))
mark(first, Tag("two"))
collect(first)
collect(second)
collect(first)
print(first("abc"), second("xyz"))
