from typing import Any, Callable


class Handler:
    label: str
    action: Callable[[Any], Any]

    def __init__(self, action: Callable[[Any], Any]) -> None:
        self.label = action.__name__
        self.action = action


print(Handler(str).label)
print(Handler(int).action is int)
