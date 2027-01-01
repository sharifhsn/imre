"""A displayed function argument keeps its owner without changing its signature."""

from typing import Callable


def doubled(x: int) -> int:
    return x * 2


def adjusted(x: int) -> int:
    return x + 1


class InvalidOption(Exception):
    def __init__(self, name: str, callback: Callable[[int], int]) -> None:
        super().__init__(name, callback)


def check(flag: bool) -> None:
    callback = adjusted if flag else doubled
    expected = "adjusted" if flag else "doubled"
    try:
        raise InvalidOption("mode", callback)
    except InvalidOption as exc:
        args = exc.args
        print(args is exc.args, len(args))
        print(repr(args[0]), repr(args[1]).startswith("<function " + expected + " at 0x"))
        print(repr(args) == "('mode', " + repr(args[1]) + ")")
        print(str(exc) == repr(args))
        print(callback(5))


check(True)
check(False)
