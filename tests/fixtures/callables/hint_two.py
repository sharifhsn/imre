from typing import Any, Callable


def display(label: str | None = "unset", count: int = 4, *, visible: bool = True) -> str:
    tag = label if label is not None else "(nil)"
    return tag + "/" + str(count) + "/" + str(visible)


def package(**cfg: Any) -> str:
    cfg["label"] = None
    cfg["label"] = "b"
    return display(**cfg)


print(package())
