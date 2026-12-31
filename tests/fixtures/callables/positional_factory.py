"""A closed callable interface shared by named functions and constructors."""

from typing import Callable, Union


class Pattern:
    def __init__(self, label: str) -> None:
        self.label = label


class Basic(Pattern):
    def __init__(self, label: str, enabled: bool = True) -> None:
        super().__init__(label + ("!" if enabled else "?"))


def special(label: str) -> Pattern:
    return Pattern(label + ".")


def register(
    registry: dict[str, Callable[[str], Pattern]],
    name: str,
    factory: Union[type[Pattern], Callable[[str], Pattern]],
) -> None:
    if not callable(factory):
        raise TypeError("factory required")
    registry[name] = factory


def create(factory: Callable[[str], Pattern] | type[Pattern], text: str) -> Pattern:
    return factory(text)


def check() -> None:
    registry: dict[str, Callable[[str], Pattern]] = {}
    register(registry, "plain", Pattern)
    register(registry, "sub", Basic)
    register(registry, "fn", special)
    register(registry, "alias", Basic)
    for name in ["plain", "sub", "fn", "alias"]:
        print(registry[name](name).label)
    print(create(special, "call").label)
    print(create(Basic, "class").label)


check()
