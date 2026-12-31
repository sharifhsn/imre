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


class Child(Report):
    def __call__(self, n: int) -> int:
        return n + 20


r = Child("key")
tag(r, Packet("value"))
tag(sample, Packet("again"))
print(r(2))
