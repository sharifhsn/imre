from typing import Any, Callable


def mark(action: Callable[[str], str], tag: str) -> None:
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


def first(value: str, prefix: str = 'x') -> str:
    return prefix + value.upper()


def second(value: str) -> str:
    return "[" + value + "]"


collect(first)
mark(first, "one")
mark(second, "other")
mark(first, "two")
collect(first)
collect(second)
collect(first)
print(first("abc"), second("xyz"))
