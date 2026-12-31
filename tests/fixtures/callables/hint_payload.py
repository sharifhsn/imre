from typing import Any, Callable


def display(label: str | None = "unset", count: int = 4, *, visible: bool = True) -> str:
    tag = label if label is not None else "(nil)"
    return tag + "/" + str(count) + "/" + str(visible)


def package(message: str | None, **cfg: Any) -> str:
    cfg["label"] = message
    return display(**cfg)


print(package(None), package('alpha'))
