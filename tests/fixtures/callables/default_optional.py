from typing import Callable


def maybe(name: str | None = "x") -> str:
    if name is None:
        return "none"
    return name


def use(f: Callable[[], str]) -> str:
    return f()


print(use(maybe), maybe(None))
