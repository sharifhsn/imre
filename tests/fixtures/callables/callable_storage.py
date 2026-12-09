"""Plain functions, bound methods, cached functions and partials stored as values."""

from functools import cache, partial
from typing import Callable


class Button:
    def __init__(self, label: str) -> None:
        self.label = label
        self.clicks = 0
        self.on_click: Callable[[str], str] = shout
        self.hooks: list[Callable[[], str]] = []

    def click(self) -> str:
        self.clicks += 1
        return f"{self.label}:{self.clicks}"

    def fire(self) -> str:
        return self.on_click(self.label)

    def explode(self) -> str:
        raise RuntimeError(f"{self.label} exploded")

    @staticmethod
    def twice(value: int) -> int:
        return value * 2

    @classmethod
    def named(cls, value: int) -> "Button":
        return cls(f"button{value}")


class Registry:
    def __init__(self) -> None:
        self.values: dict[str, int] = {}

    def set(self, key: str, value: int) -> None:
        self.values[key] = value

    def get(self, key: str) -> int:
        return self.values.get(key, -1)


def shout(text: str) -> str:
    return text.upper()


def quiet(text: str) -> str:
    return text.lower()


def increment(value: int) -> int:
    return value + 1


def add(left: int, right: int) -> int:
    return left + right


@cache
def slow(value: int) -> int:
    print("computing", value)
    return value * 2


_REGISTRY = Registry()
set_value = _REGISTRY.set
get_value = _REGISTRY.get
transforms: list[Callable[[str], str]] = [shout, quiet]


def main() -> None:
    steps: list[Callable[[int], int]] = [increment, Button.twice, increment]
    value = 1
    for step in steps:
        value = step(value)
    print(value, len(steps), steps[1](10))

    buttons = [Button("ok"), Button("cancel")]
    dispatch: dict[str, Callable[[], str]] = {}
    for button in buttons:
        dispatch[button.label] = button.click
    print([dispatch[key]() for key in sorted(dispatch)])
    print(dispatch["ok"](), buttons[0].clicks, buttons[1].clicks)
    try:
        dispatch["missing"]()
    except KeyError as error:
        print("KeyError:", error)

    pair = (buttons[0].click, increment)
    print(pair[0](), pair[1](41))

    print(buttons[0].fire(), [transform("Mixed") for transform in transforms])
    buttons[0].on_click = quiet
    buttons[1].on_click = buttons[0].on_click
    print(buttons[0].fire(), buttons[1].fire())
    saved = buttons[1].on_click
    print(saved("SAVED"))

    buttons[0].hooks.append(buttons[1].click)
    buttons[1].hooks.append(buttons[0].click)
    buttons[1].hooks.append(buttons[1].explode)
    print([hook() for hook in buttons[0].hooks], buttons[1].hooks[0]())
    try:
        print([hook() for hook in buttons[1].hooks])
    except RuntimeError as error:
        print("RuntimeError:", error, buttons[0].clicks)

    set_value("a", 1)
    print(get_value("a"), get_value("b"))
    print(_REGISTRY.values)

    cached: list[Callable[[int], int]] = [slow, increment, slow]
    print([stage(3) for stage in cached])
    both = (slow, increment)
    print(both[0](3), both[1](5), both[0](6), slow.cache_info().hits)

    partials: list[Callable[[int], int]] = [partial(add, 10), partial(add, 5)]
    print([stage(3) for stage in partials])
    makers: list[Callable[[int], Button]] = [Button.named, Button.named]
    print([maker(index).label for index, maker in enumerate(makers)])


main()
