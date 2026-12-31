from typing import Any, Callable


def display(label: str | None = "unset", count: int = 4, *, visible: bool = True) -> str:
    tag = label if label is not None else "(nil)"
    return tag + "/" + str(count) + "/" + str(visible)


def consume(bad: str) -> str:
    return bad


def package(**cfg: Any) -> str:
    cfg["bad"] = "v"
    cfg.pop("bad", None)
    try:
        return consume(**cfg)
    except TypeError as e:
        return str(e)


print(package())
