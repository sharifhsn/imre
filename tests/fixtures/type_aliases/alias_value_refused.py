"""A type alias used as a run-time value stays refused."""

import typing

Text = typing.Union[str, bytes]


def check(value: object) -> bool:
    return isinstance(value, Text)


print(check("a"), check(3))
