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


def tag(action: Callable[..., Any], value: Packet) -> None:
    if isinstance(action, Report):
        action.items.append(value)
        print(action.title, len(action.items))
    else:
        print(action.__name__, value.text)


def pack(func: Report | Callable[..., Any]) -> None:
    tag(func, Packet("a"))
    tag(func, Packet("b"))


pack(Report("alias"))
pack(sample)
