from typing import Any, Callable


def write(label: str = "none", size: int = 3, **extra: Any) -> str:
    return label + ":" + str(size) + "/" + str(len(extra))


def emit(**fields: Any) -> str:
    return write(label="first", **fields)


try:
    print(emit(label="mine"))
except TypeError as err:
    print(str(err))
