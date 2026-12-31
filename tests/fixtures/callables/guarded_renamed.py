from typing import Any, Callable, TypeVar


class Packet:
    def __init__(self, text: str) -> None:
        self.text = text


class Stage:
    def __init__(self, title: str) -> None:
        self.title = title
        self.items: list[Packet] = []

    def __call__(self, n: int) -> int:
        return n + len(self.items)


def sample(n: int) -> int:
    return n * 3


def describe(callback: Callable[..., Any]) -> None:
    if isinstance(callback, Stage):
        print("object", callback.title)
    else:
        print("plain", callback.__name__)


describe(sample)
describe(Stage("tag"))
