from typing import Any


class Mode:
    def __init__(self, key: int) -> None:
        self.key = key


def classify(*, tag: type[Any] | Mode | None) -> bool:
    return tag is int or tag is None


def forward(x: Any) -> bool:
    return classify(tag=x)


print(forward(None), forward(int), forward(Mode(4)), forward(str))
