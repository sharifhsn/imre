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


def show(item: Callable[..., Any]) -> None:
    if isinstance(item, Packet):
        print(item.text)
    if isinstance(item, Report):
        print("object", item.title)
    else:
        print("plain", item.__name__)


show(sample)
show(Report("tag"))
