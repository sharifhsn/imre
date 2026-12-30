from typing import Any


def left() -> Any:
    print("L")
    return 11


def right() -> Any:
    print("R")
    return "text"


def indirect(fn: Any) -> Any:
    if callable(fn):
        return fn()
    return 0


def main() -> None:
    f: Any = left
    print(indirect(f))
    f = 10
    print(indirect(f))
    f = right
    print(indirect(f))


main()


def look(value: Any) -> None:
    print(callable(value), bool(value), isinstance(value, int), type(value).__name__)
    try:
        print(len(value))
    except TypeError as exc:
        print(str(exc))


look(left)
look(0)
look("abc")
