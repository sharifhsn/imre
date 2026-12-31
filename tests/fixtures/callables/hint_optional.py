from typing import Any, Callable


def display(label: str | None = "unset", count: int = 4, *, visible: bool = True) -> str:
    tag = label if label is not None else "(nil)"
    return tag + "/" + str(count) + "/" + str(visible)


def package(ok: bool, **cfg: Any) -> str:
    if ok:
        cfg["label"] = "tag"
    else:
        cfg["label"] = None
    return display(**cfg)


print(package(True), package(False))
