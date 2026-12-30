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


class Tool:
    def __init__(self, theme: str) -> None:
        self.theme = theme
        self.cells: list[Entry] = []

    def __call__(self) -> None:
        print(self.theme)


def store(callback: Callable[..., Any], value: Entry) -> None:
    if isinstance(callback, Tool):
        callback.cells.append(value)
        return
    if not hasattr(callback, "__cargo__"):
        callback.__cargo__ = []
    callback.__cargo__.append(value)


def sample() -> None:
    print("executed")


def gather(f: Callable[..., Any], **opts: Any) -> str:
    if isinstance(f, Tool):
        raise ValueError(f.theme)
    supplied = opts.pop("parts", None)
    fields = supplied if supplied is not None else []
    try:
        extra = f.__cargo__
    except AttributeError:
        pass
    else:
        del f.__cargo__
        fields.extend(reversed(extra))
    return render(parts=fields)


store(sample, Entry("a"))
store(sample, Entry("b"))
print(gather(sample))
print(gather(sample))
tool = Tool("typed")
store(tool, Entry("token"))
try:
    print(gather(tool))
except ValueError as caught:
    print(str(caught), tool.cells[0].label)
