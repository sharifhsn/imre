from typing import Any, Callable


def write(label: str = "none", size: int = 3, **extra: Any) -> str:
    return label + ":" + str(size) + "/" + str(len(extra))


def emit(label: int, /, **fields: Any) -> str:
    return write(size=label, **fields)


print(emit(1, label="name"))
