from typing import Any, Callable


def mark(action: Callable[..., Any], tag: str) -> None:
    if not hasattr(action, "labels"):
        action.labels = []
    action.labels.append(tag)


def collect(handler: Callable[..., Any]) -> None:
    try:
        labels = handler.labels
    except AttributeError as exc:
        print("missing", exc)
    else:
        del handler.labels
        print("removed", hasattr(handler, "labels"))
        for label in reversed(labels):
            print(label)


def first(value: str) -> str:
    return value.upper()


def second(value: str) -> str:
    return "[" + value + "]"


try:
    del first.labels
except AttributeError as exc:
    print("no attribute", repr(str(exc)))
mark(first, "initial")
print(hasattr(first, "labels"))
collect(first)
