"""An alias that names a class before its definition raises NameError in Python."""

import typing

Pair = typing.Union[int, Later]


class Later:
    pass


def show(value: Pair) -> None:
    print(value)


show(1)
