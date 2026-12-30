from typing import Callable, Mapping


def argument() -> int:
    print("argument")
    return 4


def triple(x: int) -> int:
    return 3 * x


def dispatch(mapping: Mapping[bytes, Callable[[int], int]], key: bytes) -> None:
    try:
        print(mapping[key](argument()))
    except KeyError:
        print("missing")


dispatch({b"a": triple}, b"no")
dispatch({b"a": triple}, b"a")
