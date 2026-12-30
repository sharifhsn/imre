from typing import Any, Callable


class Entry:
    def __init__(self, label: str):
        self.label = label


def render(parts: list[Entry] | None = None, title: str | None = None, size: int = 5) -> str:
    text = title if title is not None else "untitled"
    if parts is not None:
        for part in parts:
            text += "|" + part.label
    return text + " " + str(size)


def make(**opts: Any) -> str:
    fields = []
    fields.append(Entry("added"))
    return render(parts=fields, **opts)


print(make())
