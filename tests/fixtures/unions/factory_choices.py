from collections.abc import Callable
from typing import Union


class Value:
    def __init__(self, name: str) -> None:
        self.name = name


def prefix(text: str) -> Value:
    return Value("factory-" + text)


def choose(action: Union[str, type[Value], Callable[[str], Value], None] = None) -> str:
    if action is None:
        return "empty"
    if isinstance(action, str):
        return action.upper()
    return action("saved").name


def select(action: Callable[[str], Value] | str) -> str:
    if callable(action):
        return action("selected").name
    return action


def run() -> None:
    print(choose(), choose(None), choose("text"))
    print(choose(Value), choose(prefix))
    print(select(prefix), select("named"))


run()
