from typing import Any


class Reader:
    def __init__(self, key: str) -> None:
        self.key = key


def read(value: type[Any] | Reader | None, fallback: Any) -> type[Any] | tuple[type[Any], ...] | Reader | None:
    if value is not None:
        return value
    if fallback is None:
        return None
    if isinstance(fallback, tuple):
        return tuple(map(type, fallback))
    return type(fallback)


def inspect(value: Any | None = None, fallback: Any = None) -> None:
    """Observe the original identity through the receiving function."""
    found = read(value, fallback)
    print(found is value, found is int, found is str, found is None)
    if isinstance(found, tuple):
        print(found)
    if isinstance(found, Reader):
        print(found.key)


inspect()
inspect(fallback=7)
inspect(fallback=("abc", 5))
inspect(Reader("abc"), False)
inspect(str, 8)
inspect(None, "x")


def bind(value: type[Any] | Reader) -> None:
    holder: type[Any] | Reader | None = None
    result = (holder := value)
    print(result is value, holder is value)
    selected = (holder := str)
    print(selected is str, holder is selected)
    if isinstance(result, Reader):
        print(result.key)


bind(int)
bind(Reader("survives"))
