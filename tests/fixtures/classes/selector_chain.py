from typing import Any


class Mode:
    def __init__(self, key: int) -> None:
        self.key = key


def outer(tag: Any = None) -> bool:
    return forward(tag)


def classify(*, tag: type[Any] | Mode | None) -> bool:
    return tag is int or tag is None


def forward(x: Any) -> bool:
    return classify(tag=x)


print(outer(), outer(int), outer(Mode(4)), outer(str))
