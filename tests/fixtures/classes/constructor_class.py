from typing import Any, Callable


class Handler:
    label: str
    action: Callable[[Any], Any]

    def __init__(self, action: Callable[[Any], Any]) -> None:
        self.label = action.__name__
        self.action = action


def make(cls: type[Any]) -> Handler:
    return Handler(cls)


for label in [1, 2]:
    x = make(str)
    print(x.label, x.action is str)
print(make(bool).label)
