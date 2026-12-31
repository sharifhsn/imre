from typing import Any, Callable


def display(label: str | None = "unset", count: int = 4, *, visible: bool = True) -> str:
    tag = label if label is not None else "(nil)"
    return tag + "/" + str(count) + "/" + str(visible)


def packet(data: bytes, *, size: int = 1) -> str:
    return str(len(data)) + "/" + str(size)


def package(**cfg: Any) -> str:
    cfg["data"] = b"sun"
    return packet(**cfg)


print(package())
