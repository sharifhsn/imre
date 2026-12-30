from typing import Any, Callable, TypeVar


class Packet:
    def __init__(self, text: str) -> None:
        self.text = text


class Report:
    def __init__(self, title: str) -> None:
        self.title = title
        self.items: list[Packet] = []

    def __call__(self, n: int) -> int:
        return n + len(self.items)


def sample(n: int) -> int:
    return n * 3


def mark(action: Callable[..., Any], value: Packet) -> None:
    if isinstance(action, Report):
        action.items.append(value)
    else:
        if not hasattr(action, "items"):
            action.items = []
        action.items.append(value)


r = Report("tagged")
mark(sample, Packet("callback"))
mark(r, Packet("object"))
mark(sample, Packet("next"))
print(r.items[0].text, len(sample.items), sample.items[1].text)
print(sample(2), r(2))
