"""A displayed function argument keeps its owner without changing its signature."""

from typing import Callable


def doubled(x: int) -> int:
    return x * 2


def adjusted(x: int) -> int:
    return x + 1


class InvalidOption(Exception):
    def __init__(self, name: str, callback: Callable[[int], int]) -> None:
        super().__init__(name, callback)

    @property
    def option(self) -> str:
        return self.args[0]

    @property
    def original(self) -> Callable[[int], int]:
        return self.args[-1]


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
        print(exc.option.upper(), exc.original(5), callback(5))
        print(exc.original is callback)
        try:
            print(exc.args[2])
        except IndexError:
            print("bounds")


check(True)
check(False)
