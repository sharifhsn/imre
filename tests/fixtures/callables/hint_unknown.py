from typing import Any, Callable


def display(label: str | None = "unset", count: int = 4, *, visible: bool = True) -> str:
    tag = label if label is not None else "(nil)"
    return tag + "/" + str(count) + "/" + str(visible)


def package(**cfg: Any) -> str:
    cfg["invalid"] = "v"
    try:
        return display(**cfg)
    except TypeError as e:
        return str(e)


print(package())
