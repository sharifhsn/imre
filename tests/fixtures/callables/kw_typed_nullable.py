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


def make(**opts: list[Entry] | None) -> str:
    supplied = opts.pop("parts", None)
    fields = supplied if supplied is not None else []
    fields.append(Entry("added"))
    return render(parts=fields)


items = [Entry("first")]
print(make(parts=items))
print(items[-1].label)
